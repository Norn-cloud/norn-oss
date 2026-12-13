//! Entity lineage, lifecycle path resolution, and property schema helpers for `seed`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{
    ActionEffectProgram, ActionRoot, EntityRoot, InterfaceDef, Lifecycle, ObjectTypeDef,
    ObjectTypeExtension, Property, PropertyType, PropertyTypeDef, PropertyUpdatePolicy, UnitSystem,
};
use serde::Deserialize;
use serde_json::{Map, Value, json, value::RawValue};

const MAX_LINEAGE_DEPTH: usize = 32;
const MAX_REF_DEPTH: usize = 16;

pub(super) struct IndexedObject {
    pub(super) artifact_id: String,
    pub(super) version: String,
    pub(super) def: ObjectTypeDef,
    pub(super) unit_deps: Vec<(String, String)>,
}

pub(super) struct IndexedInterface {
    pub(super) artifact_id: String,
    pub(super) version: String,
    pub(super) def: InterfaceDef,
}

struct IndexedExtension {
    ext: ObjectTypeExtension,
    unit_deps: Vec<(String, String)>,
}

#[derive(Default)]
pub(super) struct EntityIndex {
    pub(super) object_types: BTreeMap<String, IndexedObject>,
    pub(super) interfaces: BTreeMap<String, IndexedInterface>,
    extensions: BTreeMap<String, Vec<IndexedExtension>>,
    property_types: BTreeMap<String, PropertyTypeDef>,
    transition_independent_of: BTreeMap<(String, String, String), BTreeSet<String>>,
}

#[derive(Deserialize)]
struct RawDependency {
    #[serde(rename = "artifactId")]
    artifact_id: String,
    version: String,
}

#[derive(Deserialize)]
struct RawEntityEnvelope<'a> {
    #[serde(rename = "artifactId")]
    artifact_id: String,
    version: String,
    kind: &'a str,
    #[serde(default)]
    dependencies: Vec<RawDependency>,
    #[serde(borrow)]
    payload: &'a RawValue,
}

fn unit_pack_deps(deps: &[RawDependency]) -> Vec<(String, String)> {
    deps.iter()
        .filter(|dep| {
            dep.artifact_id
                .strip_prefix("units.")
                .and_then(|rest| rest.strip_suffix(".UnitDefinition.entity"))
                .is_some_and(|segment| !segment.is_empty() && !segment.contains('.'))
        })
        .map(|dep| (dep.artifact_id.clone(), dep.version.clone()))
        .collect()
}

pub(super) struct EffectiveTarget {
    pub(super) entity_artifact_id: String,
    pub(super) entity_version: String,
    pub(super) immutable: bool,
    pub(super) immutable_after_create_props: BTreeSet<String>,
    pub(super) lineage_types: BTreeSet<String>,
    pub(super) interfaces: BTreeSet<String>,
    pub(super) properties: BTreeMap<String, Property>,
    pub(super) lifecycles: BTreeMap<String, Lifecycle>,
    pub(super) links: BTreeMap<String, String>,
    pub(super) unit_deps: BTreeSet<(String, String)>,
    pub(super) default_id_field: String,
}

impl EffectiveTarget {
    pub(super) fn is_reversible_event(&self) -> bool {
        self.interfaces.contains("core.ReversibleEvent")
            || (self
                .properties
                .get("is_reversal")
                .is_some_and(|p| matches!(p.property_type, PropertyType::Boolean {}))
                && self.links.contains_key("reverses"))
    }

    pub(super) fn lifecycle_default_state(&self, prop: &str) -> Option<&str> {
        self.properties
            .get(prop)
            .and_then(|p| p.default.as_ref())
            .and_then(|d| d.0.as_string())
    }

    pub(super) fn ordered_lifecycle_props(&self) -> Vec<&String> {
        let mut dependencies: BTreeMap<&String, BTreeSet<&String>> = BTreeMap::new();
        let mut dependents: BTreeMap<&String, BTreeSet<&String>> = BTreeMap::new();
        for (key, machine) in &self.lifecycles {
            let incoming = dependencies.entry(key).or_default();
            for path in machine
                .transitions
                .iter()
                .flat_map(norn_ir::Transition::guard_reads)
            {
                if path.alias == "self"
                    && path.hops.is_empty()
                    && let Some((source, _)) = self.lifecycles.get_key_value(path.property.as_str())
                    && source != key
                {
                    incoming.insert(source);
                    dependents.entry(source).or_default().insert(key);
                }
            }
        }
        let mut ready: BTreeSet<_> = dependencies
            .iter()
            .filter(|(_, reads)| reads.is_empty())
            .map(|(key, _)| *key)
            .collect();
        let mut ordered = Vec::with_capacity(dependencies.len());
        while let Some(key) = ready.pop_first() {
            ordered.push(key);
            dependencies.remove(key);
            for &target in dependents.get(key).into_iter().flatten() {
                if let Some(reads) = dependencies.get_mut(target)
                    && reads.remove(key)
                    && reads.is_empty()
                {
                    ready.insert(target);
                }
            }
        }
        ordered.extend(dependencies.into_keys());
        ordered
    }
}

/// Find the shortest declared transition path from an initial state of `lc` to `target_state`.
pub(super) fn find_transition_path(
    object_type: &str,
    lc: &Lifecycle,
    default_state: Option<&str>,
    target_state: &str,
) -> Result<Vec<String>, String> {
    let starts: Vec<&str> = if let Some(def) = default_state
        && lc.initial.iter().any(|s| s == def)
    {
        if target_state == def {
            return Ok(Vec::new());
        }
        vec![def]
    } else {
        if lc.initial.iter().any(|s| s == target_state) {
            return Ok(Vec::new());
        }
        lc.initial.iter().map(String::as_str).collect()
    };
    let mut adj: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for tr in &lc.transitions {
        for from in &tr.from {
            adj.entry(from.as_str())
                .or_default()
                .push((tr.to.as_str(), tr.id.0.as_str()));
        }
    }
    let mut visited: BTreeSet<&str> = starts.iter().copied().collect();
    let mut queue: VecDeque<(&str, Vec<String>)> =
        starts.into_iter().map(|s| (s, Vec::new())).collect();
    while let Some((state, path)) = queue.pop_front() {
        if let Some(edges) = adj.get(state) {
            for &(next, tr_id) in edges {
                let mut next_path = path.clone();
                next_path.push(tr_id.to_owned());
                if next == target_state {
                    return Ok(next_path);
                }
                if visited.insert(next) {
                    queue.push_back((next, next_path));
                }
            }
        }
    }
    Err(format!(
        "seed step for `{object_type}` cannot reach lifecycle state `{target_state}` on `{}` from initial state(s) {:?}",
        lc.property.0, lc.initial
    ))
}

impl EntityIndex {
    pub(super) fn from_raw_artifacts<'a>(
        artifacts: impl IntoIterator<Item = &'a Box<RawValue>>,
    ) -> Self {
        let mut index = Self::default();
        for raw in artifacts {
            let Ok(env) = serde_json::from_str::<RawEntityEnvelope<'_>>(raw.get()) else {
                continue;
            };
            if env.kind == "action" {
                if let Ok(action) = serde_json::from_str::<ActionRoot>(env.payload.get())
                    && !action.independent_of.is_empty()
                    && let Some(ActionEffectProgram::FireTransition {
                        object_kind,
                        lifecycle,
                        transition,
                        ..
                    }) = action.effect_program
                {
                    let entry = index
                        .transition_independent_of
                        .entry((object_kind, lifecycle.0, transition.0))
                        .or_default();
                    for prop in action.independent_of {
                        entry.insert(prop.0);
                    }
                }
                continue;
            }
            if env.kind != "entity" {
                continue;
            }
            let Ok(root) = serde_json::from_str::<EntityRoot>(env.payload.get()) else {
                continue;
            };
            let unit_deps = unit_pack_deps(&env.dependencies);
            match root {
                EntityRoot::V2(obj) => {
                    index.object_types.insert(
                        obj.object_type.name.0.clone(),
                        IndexedObject {
                            artifact_id: env.artifact_id,
                            version: env.version,
                            def: obj.object_type,
                            unit_deps,
                        },
                    );
                }
                EntityRoot::V2Interface(iface) => {
                    index.interfaces.insert(
                        iface.interface.name.0.clone(),
                        IndexedInterface {
                            artifact_id: env.artifact_id,
                            version: env.version,
                            def: iface.interface,
                        },
                    );
                }
                EntityRoot::V2Extension(ext) => {
                    index
                        .extensions
                        .entry(ext.object_type_extension.target.0.clone())
                        .or_default()
                        .push(IndexedExtension {
                            ext: ext.object_type_extension,
                            unit_deps,
                        });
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

    fn collect_interface_members(
        &self,
        iface_name: &str,
        interfaces: &mut BTreeSet<String>,
        properties: &mut BTreeMap<String, Property>,
        lifecycles: &mut BTreeMap<String, Lifecycle>,
        links: &mut BTreeMap<String, String>,
    ) {
        interfaces.insert(iface_name.to_owned());
        let Some(iface) = self.interfaces.get(iface_name) else {
            return;
        };
        let owners = iface
            .def
            .contract_owners(|name| self.interfaces.get(name.as_str()).map(|i| &i.def));
        for owner in owners {
            interfaces.insert(owner.name.0.clone());
            for lc in &owner.lifecycles {
                lifecycles.insert(lc.property.0.clone(), lc.clone());
            }
            for link in &owner.links {
                links.insert(link.id.0.clone(), link.target.0.clone());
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

    pub(super) fn effective_target(&self, object_type: &str) -> Option<EffectiveTarget> {
        let leaf = self.object_types.get(object_type)?;
        let mut lineage = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cursor = Some(leaf);
        for _ in 0..MAX_LINEAGE_DEPTH {
            let Some(current) = cursor else {
                break;
            };
            if !seen.insert(current.def.name.0.clone()) {
                break;
            }
            lineage.push(current);
            cursor = current
                .def
                .extends
                .as_ref()
                .and_then(|parent| self.object_types.get(parent.as_str()));
        }
        lineage.reverse();

        let mut immutable = false;
        let mut immutable_after_create_props: BTreeSet<String> = BTreeSet::new();
        let mut lineage_types: BTreeSet<String> = BTreeSet::new();
        let mut interfaces: BTreeSet<String> = BTreeSet::new();
        let mut properties: BTreeMap<String, Property> = BTreeMap::new();
        let mut lifecycles: BTreeMap<String, Lifecycle> = BTreeMap::new();
        let mut links: BTreeMap<String, String> = BTreeMap::new();
        let mut unit_deps: BTreeSet<(String, String)> = BTreeSet::new();
        let mut primary_key_field: Option<String> = None;
        let mut fallback_key_field: Option<String> = None;

        for ancestor in &lineage {
            lineage_types.insert(ancestor.def.name.0.clone());
            immutable |= ancestor.def.immutable;
            unit_deps.extend(ancestor.unit_deps.iter().cloned());
            for iface_name in &ancestor.def.implements {
                self.collect_interface_members(
                    iface_name.as_str(),
                    &mut interfaces,
                    &mut properties,
                    &mut lifecycles,
                    &mut links,
                );
            }
            for lc in &ancestor.def.lifecycles {
                lifecycles.insert(lc.property.0.clone(), lc.clone());
            }
            for link in &ancestor.def.links {
                links.insert(link.id.0.clone(), link.target.0.clone());
            }
            for prop in &ancestor.def.properties {
                if prop.immutable_after_create.is_create_only() {
                    immutable_after_create_props.insert(prop.id.0.clone());
                }
                let mut merged = prop.clone();
                if merged.default.is_none()
                    && let Some(prev) = properties.get(prop.id.as_str())
                {
                    merged.default.clone_from(&prev.default);
                }
                properties.insert(prop.id.0.clone(), merged);
            }
            for key in &ancestor.def.identity {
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
            if let Some(exts) = self.extensions.get(ancestor.def.name.as_str()) {
                for indexed in exts {
                    unit_deps.extend(indexed.unit_deps.iter().cloned());
                    for prop in &indexed.ext.properties {
                        if prop.immutable_after_create.is_create_only() {
                            immutable_after_create_props.insert(prop.id.0.clone());
                        }
                        properties.insert(prop.id.0.clone(), prop.clone());
                    }
                    for link in &indexed.ext.links {
                        links.insert(link.id.0.clone(), link.target.0.clone());
                    }
                }
            }
        }

        Some(EffectiveTarget {
            entity_artifact_id: leaf.artifact_id.clone(),
            entity_version: leaf.version.clone(),
            immutable,
            immutable_after_create_props,
            lineage_types,
            interfaces,
            properties,
            lifecycles,
            links,
            unit_deps,
            default_id_field: primary_key_field
                .or(fallback_key_field)
                .unwrap_or_else(|| "id".to_owned()),
        })
    }

    pub(super) fn transition_independent_of(
        &self,
        effective: &EffectiveTarget,
        lifecycle: &str,
        transition: &str,
    ) -> Vec<String> {
        let mut props = BTreeSet::new();
        for kind in effective
            .lineage_types
            .iter()
            .chain(effective.interfaces.iter())
        {
            if let Some(found) = self.transition_independent_of.get(&(
                kind.clone(),
                lifecycle.to_owned(),
                transition.to_owned(),
            )) {
                props.extend(found.iter().cloned());
            }
        }
        props.into_iter().collect()
    }

    pub(super) fn property_is_integer(&self, prop: &Property) -> bool {
        matches!(
            self.resolve_property_type(prop),
            PropertyType::Integer { .. }
        )
    }

    pub(super) fn property_is_text(&self, prop: &Property) -> bool {
        matches!(self.resolve_property_type(prop), PropertyType::Text { .. })
    }

    pub(super) fn property_is_timestamp(&self, prop: &Property) -> bool {
        matches!(
            self.resolve_property_type(prop),
            PropertyType::Timestamp { .. }
        )
    }

    fn resolve_property_type<'a>(&'a self, prop: &'a Property) -> &'a PropertyType {
        let mut current = &prop.property_type;
        for _ in 0..MAX_REF_DEPTH {
            let PropertyType::Ref { name, .. } = current else {
                break;
            };
            if let Some(def) = self.property_types.get(name.as_str()) {
                current = &def.property_type;
            } else {
                break;
            }
        }
        current
    }

    pub(super) fn property_uses_ucum(&self, prop: &Property) -> bool {
        let mut current = &prop.property_type;
        for _ in 0..MAX_REF_DEPTH {
            let PropertyType::Ref { name, .. } = current else {
                break;
            };
            if let Some(def) = self.property_types.get(name.as_str()) {
                current = &def.property_type;
            } else {
                break;
            }
        }
        matches!(
            current,
            PropertyType::Decimal { unit, per_unit, .. }
                if unit.as_ref().is_some_and(|u| u.system == UnitSystem::Ucum)
                    || per_unit.as_ref().is_some_and(|u| u.system == UnitSystem::Ucum)
        )
    }

    pub(super) fn property_schema(&self, prop: &Property) -> Value {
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
