//! Indexed ontology pool for Ring-1 UI semantic anchor validation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_checker::consumption::ConsumptionIndex;
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, ArtifactPayload, EntityRoot,
    InterfaceDef, JsonValue, ObjectTypeDef, Property, PropertyType, PropertyTypeDef, ScopeRef,
    WidgetUx,
};

use super::datalog::in_slice;

const MEASURE_ANCESTORS: &[&str] = &["core.Measure", "core.Money"];
const INTERVAL_ANCESTORS: &[&str] = &[
    "core.TimeInterval",
    "time.WorkingWindow",
    "time.MaterializedWindow",
];
const MEASURE_REF_NAMES: &[&str] = &["core.money_amount", "core.quantity", "core.measure_value"];

pub(super) enum MeasurePropertyStatus {
    RequiresUnitOrCurrency,
    Unitless,
    UnknownProperty,
}

pub(super) struct IndexedWidget {
    pub(super) envelope: ArtifactEnvelope,
    pub(super) ux: WidgetUx,
}

pub(super) struct OntologyPool {
    pub(super) consumption: ConsumptionIndex,
    object_by_artifact: BTreeMap<String, String>,
    property_types: BTreeMap<String, PropertyTypeDef>,
    actions_by_version: BTreeMap<(String, String), ActionRoot>,
    actions: BTreeMap<String, ActionRoot>,
    pub(super) widgets: Vec<IndexedWidget>,
}

impl OntologyPool {
    pub(super) fn build<'a>(pool: impl IntoIterator<Item = &'a ArtifactEnvelope>) -> Self {
        let pool: Vec<_> = pool.into_iter().collect();
        let consumption = ConsumptionIndex::from_artifacts(pool.iter().copied());
        let mut this = Self {
            consumption,
            object_by_artifact: BTreeMap::new(),
            property_types: BTreeMap::new(),
            actions_by_version: BTreeMap::new(),
            actions: BTreeMap::new(),
            widgets: Vec::new(),
        };
        for artifact in pool {
            this.index_artifact(artifact);
        }
        this
    }

    fn index_artifact(&mut self, artifact: &ArtifactEnvelope) {
        if let ArtifactPayload::Entity(payload) = &artifact.payload
            && let Ok(root) = serde_json::to_value(payload.to_json_value())
                .and_then(serde_json::from_value::<EntityRoot>)
        {
            if let EntityRoot::V2(entity) = root {
                self.object_by_artifact.insert(
                    artifact.artifact_id.clone(),
                    entity.object_type.name.as_str().to_owned(),
                );
            } else if let EntityRoot::V2PropertyTypes(catalog) = root {
                for def in catalog.property_types {
                    self.property_types
                        .insert(def.name.as_str().to_owned(), def);
                }
            }
        } else if let ArtifactPayload::Action(payload) = &artifact.payload
            && let Ok(root) = serde_json::to_value(payload.to_json_value())
                .and_then(serde_json::from_value::<ActionRoot>)
        {
            self.actions_by_version.insert(
                (artifact.artifact_id.clone(), artifact.version.clone()),
                root.clone(),
            );
            self.actions.insert(artifact.artifact_id.clone(), root);
        } else if let ArtifactPayload::Widget(payload) = &artifact.payload
            && let Some(raw_ux) = payload.ux.as_value()
            && let Ok(ux) =
                serde_json::to_value(raw_ux).and_then(serde_json::from_value::<WidgetUx>)
        {
            self.widgets.push(IndexedWidget {
                envelope: artifact.clone(),
                ux,
            });
        }
    }

    pub(super) fn resolve_object_name(&self, raw: &str) -> String {
        if let Some(mapped) = self.object_by_artifact.get(raw) {
            return mapped.clone();
        }
        if self.consumption.object(raw).is_some() {
            return raw.to_owned();
        }
        raw.strip_suffix(".entity").unwrap_or(raw).to_owned()
    }

    pub(super) fn resolve_action<'a>(
        &'a self,
        owner: &ArtifactEnvelope,
        ux: &WidgetUx,
        action_id: &str,
    ) -> Option<&'a ActionRoot> {
        if let Some(b) = ux
            .action_bindings
            .iter()
            .find(|b| b.binding_id == action_id)
            .or_else(|| ux.action_bindings.iter().find(|b| b.action.id == action_id))
        {
            return self
                .actions_by_version
                .get(&(b.action.id.clone(), b.action.version.clone()));
        }
        if let Some(dep) = owner
            .dependencies
            .iter()
            .find(|d| d.kind == ArtifactKind::Action && d.artifact_id == action_id)
            && let Some(version) = dep.version.as_deref()
        {
            return self
                .actions_by_version
                .get(&(action_id.to_owned(), version.to_owned()));
        }
        self.actions.get(action_id)
    }

    pub(super) fn resolve_action_by_ref(
        &self,
        action_id: &str,
        version: &str,
    ) -> Option<&ActionRoot> {
        self.actions_by_version
            .get(&(action_id.to_owned(), version.to_owned()))
            .or_else(|| self.actions.get(action_id))
    }

    pub(super) fn action_root_target_object(&self, root: &ActionRoot) -> Option<String> {
        if let Some(program) = root.effect_program.as_ref() {
            let kind = match program {
                ActionEffectProgram::UpsertInputObject { object_kind, .. }
                | ActionEffectProgram::FireTransition { object_kind, .. }
                | ActionEffectProgram::MutateParentWithRows { object_kind, .. } => object_kind,
            };
            return Some(self.resolve_object_name(kind));
        }
        let kind = v2_action_target_kind(root)
            .or_else(|| root.writes.first().map(|w| w.entity_kind.as_str()))?;
        Some(self.resolve_object_name(kind))
    }

    pub(super) fn is_subtype_of(&self, candidate: &str, ancestor: &str) -> bool {
        self.consumption
            .object_lineage_names(candidate)
            .iter()
            .any(|name| name == ancestor)
    }

    fn walk_hierarchy<'a, T>(
        &'a self,
        object_type: &str,
        include_interfaces: bool,
        mut visit: impl FnMut(&str, Option<&'a ObjectTypeDef>, Option<&'a InterfaceDef>) -> Option<T>,
    ) -> Option<T> {
        let resolved = self.resolve_object_name(object_type);
        let (mut obj_seen, mut iface_queue) = (BTreeSet::new(), VecDeque::new());
        let mut cursor = if include_interfaces
            && self.consumption.object(&resolved).is_none()
            && self.consumption.interface(&resolved).is_some()
        {
            iface_queue.push_back(resolved);
            None
        } else {
            Some(resolved)
        };
        while let Some(current) = cursor.take() {
            if !obj_seen.insert(current.clone()) {
                break;
            }
            let def = self.consumption.object(&current);
            if let Some(hit) = visit(&current, def, None) {
                return Some(hit);
            }
            if let Some(def) = def {
                if include_interfaces {
                    iface_queue.extend(def.implements.iter().map(|i| i.as_str().to_owned()));
                }
                cursor = def.extends.as_ref().map(|p| p.as_str().to_owned());
            }
        }
        if !include_interfaces {
            return None;
        }
        let mut iface_seen = BTreeSet::new();
        while let Some(name) = iface_queue.pop_front() {
            if !iface_seen.insert(name.clone()) {
                continue;
            }
            let def = self.consumption.interface(&name);
            if let Some(hit) = visit(&name, None, def) {
                return Some(hit);
            }
            if let Some(def) = def {
                iface_queue.extend(def.extends.iter().map(|p| p.as_str().to_owned()));
            }
        }
        None
    }

    pub(super) fn implements_or_extends(&self, object_type: &str, targets: &[&str]) -> bool {
        let resolved = self.resolve_object_name(object_type);
        in_slice(targets, &resolved)
            || self
                .walk_hierarchy(&resolved, true, |name, _, _| {
                    in_slice(targets, name).then_some(())
                })
                .is_some()
    }

    fn ext_property<'a>(
        &'a self,
        object_name: &str,
        prop_id: &str,
        scope: &ScopeRef,
    ) -> Option<&'a Property> {
        self.consumption
            .extensions_for_scope(scope)
            .into_iter()
            .filter(|ext| ext.target.as_str() == object_name)
            .find_map(|ext| ext.properties.iter().find(|p| p.id.as_str() == prop_id))
    }

    pub(super) fn property_type_of(
        &self,
        object_type: &str,
        prop_id: &str,
        scope: &ScopeRef,
    ) -> Option<&PropertyType> {
        self.walk_hierarchy(object_type, true, |name, obj, iface| {
            if let Some(def) = obj {
                return def
                    .properties
                    .iter()
                    .find(|p| p.id.as_str() == prop_id)
                    .or_else(|| self.ext_property(name, prop_id, scope))
                    .map(|p| &p.property_type);
            }
            iface?
                .properties
                .iter()
                .find(|p| p.id.as_str() == prop_id)
                .map(|p| &p.property_type)
        })
    }

    pub(super) fn object_measure_properties(
        &self,
        object_type: &str,
        scope: &ScopeRef,
    ) -> BTreeSet<String> {
        let mut props = BTreeSet::new();
        let is_mp = |p: &Property| {
            p.currency_field.is_some()
                || p.semantic_unit.is_some()
                || self.type_has_unit(&p.property_type, &mut BTreeSet::new())
        };
        let _ = self.walk_hierarchy::<()>(object_type, true, |name, obj, iface| {
            if let Some(def) = obj {
                props.extend(
                    def.properties
                        .iter()
                        .filter(|p| is_mp(p))
                        .map(|p| p.id.as_str().to_owned()),
                );
                for ext in self
                    .consumption
                    .extensions_for_scope(scope)
                    .into_iter()
                    .filter(|e| e.target.as_str() == name)
                {
                    props.extend(
                        ext.properties
                            .iter()
                            .filter(|p| is_mp(p))
                            .map(|p| p.id.as_str().to_owned()),
                    );
                }
            }
            if let Some(def) = iface {
                for p in &def.properties {
                    if self.type_has_unit(&p.property_type, &mut BTreeSet::new()) {
                        props.insert(p.id.as_str().to_owned());
                    }
                }
            }
            None
        });
        props
    }

    pub(super) fn is_measure_object(&self, object_type: &str, scope: &ScopeRef) -> bool {
        self.implements_or_extends(object_type, MEASURE_ANCESTORS)
            || !self
                .object_measure_properties(object_type, scope)
                .is_empty()
    }

    pub(super) fn measure_property_status(
        &self,
        object_type: &str,
        prop_id: &str,
        scope: &ScopeRef,
    ) -> MeasurePropertyStatus {
        if self.implements_or_extends(object_type, MEASURE_ANCESTORS) {
            return MeasurePropertyStatus::RequiresUnitOrCurrency;
        }
        let has_meta = self
            .walk_hierarchy(object_type, false, |name, obj, _| {
                obj?.properties
                    .iter()
                    .find(|p| p.id.as_str() == prop_id)
                    .or_else(|| self.ext_property(name, prop_id, scope))
            })
            .is_some_and(|p| p.currency_field.is_some() || p.semantic_unit.is_some());
        if has_meta {
            return MeasurePropertyStatus::RequiresUnitOrCurrency;
        }
        match self.property_type_of(object_type, prop_id, scope) {
            Some(ty) if self.type_has_unit(ty, &mut BTreeSet::new()) => {
                MeasurePropertyStatus::RequiresUnitOrCurrency
            }
            Some(_) => MeasurePropertyStatus::Unitless,
            None => MeasurePropertyStatus::UnknownProperty,
        }
    }

    fn type_has_unit(&self, ty: &PropertyType, seen: &mut BTreeSet<String>) -> bool {
        if let PropertyType::Decimal {
            unit,
            currency_source,
            per_unit,
            unit_source,
            ..
        } = ty
        {
            return unit.is_some()
                || currency_source.is_some()
                || per_unit.is_some()
                || !unit_source.is_empty();
        }
        if matches!(ty, PropertyType::DecimalBinding { .. }) {
            return true;
        }
        if let PropertyType::Ref {
            name, unit_source, ..
        } = ty
        {
            return !unit_source.is_empty()
                || in_slice(MEASURE_REF_NAMES, name.as_str())
                || (seen.insert(name.as_str().to_owned())
                    && self
                        .property_types
                        .get(name.as_str())
                        .is_some_and(|d| self.type_has_unit(&d.property_type, seen)));
        }
        false
    }

    fn is_temporal_endpoint(&self, ty: &PropertyType, seen: &mut BTreeSet<String>) -> bool {
        if matches!(ty, PropertyType::Timestamp { .. } | PropertyType::Date {}) {
            return true;
        }
        if let PropertyType::Ref { name, .. } = ty {
            return matches!(name.as_str(), "iso8601.timestamp" | "iso8601.date")
                || (seen.insert(name.as_str().to_owned())
                    && self
                        .property_types
                        .get(name.as_str())
                        .is_some_and(|d| self.is_temporal_endpoint(&d.property_type, seen)));
        }
        false
    }

    pub(super) fn is_interval_object(&self, object_type: &str, scope: &ScopeRef) -> bool {
        if self.implements_or_extends(object_type, INTERVAL_ANCESTORS) {
            return true;
        }
        let has_t = |prop: &str| {
            self.property_type_of(object_type, prop, scope)
                .is_some_and(|ty| self.is_temporal_endpoint(ty, &mut BTreeSet::new()))
        };
        (has_t("starts_at") && has_t("ends_at")) || (has_t("start_at") && has_t("end_at"))
    }
}

fn v2_action_target_kind(root: &ActionRoot) -> Option<&str> {
    let act = root
        .extensions
        .as_ref()?
        .get("norn.v2/1.0.0")?
        .as_object()?
        .get("action")?
        .as_object()?;
    if let Some(bindings) = act
        .get("contract")
        .and_then(JsonValue::as_object)
        .and_then(|c| c.get("bindings"))
        .and_then(JsonValue::as_array)
    {
        let (mut consume, mut pin, mut produce) = (None, None, None);
        for b in bindings.iter().filter_map(JsonValue::as_object) {
            let Some(ot) = b.get("objectType").and_then(JsonValue::as_string) else {
                continue;
            };
            match b.get("mode").and_then(JsonValue::as_string) {
                Some("consume") if consume.is_none() => consume = Some(ot),
                Some("pin") if pin.is_none() => pin = Some(ot),
                Some("produce") if produce.is_none() => produce = Some(ot),
                _ => {}
            }
        }
        if let Some(found) = consume.or(pin).or(produce) {
            return Some(found);
        }
    }
    act.get("writes")
        .and_then(JsonValue::as_array)?
        .iter()
        .find_map(|w| w.as_object()?.get("objectType")?.as_string())
}
