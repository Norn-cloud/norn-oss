//! Indexed ontology pool for Ring-1 UI semantic anchor validation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_checker::consumption::ConsumptionIndex;
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, ArtifactPayload, EntityRoot,
    Property, PropertyType, PropertyTypeDef, ScopeRef, WidgetUx,
};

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
        let mut object_by_artifact = BTreeMap::new();
        let mut property_types = BTreeMap::new();
        let mut actions_by_version = BTreeMap::new();
        let mut actions = BTreeMap::new();
        let mut widgets = Vec::new();
        for artifact in pool {
            if let ArtifactPayload::Entity(payload) = &artifact.payload
                && let Ok(root) = serde_json::to_value(payload.to_json_value())
                    .and_then(serde_json::from_value::<EntityRoot>)
            {
                match root {
                    EntityRoot::V2(entity) => {
                        object_by_artifact.insert(
                            artifact.artifact_id.clone(),
                            entity.object_type.name.as_str().to_owned(),
                        );
                    }
                    EntityRoot::V2PropertyTypes(catalog) => {
                        for def in catalog.property_types {
                            property_types.insert(def.name.as_str().to_owned(), def);
                        }
                    }
                    EntityRoot::V2Interface(_)
                    | EntityRoot::V2Extension(_)
                    | EntityRoot::V2Markings(_)
                    | EntityRoot::V1(_) => {}
                }
            }
            if let ArtifactPayload::Action(payload) = &artifact.payload
                && let Ok(root) = serde_json::to_value(payload.to_json_value())
                    .and_then(serde_json::from_value::<ActionRoot>)
            {
                actions_by_version.insert(
                    (artifact.artifact_id.clone(), artifact.version.clone()),
                    root.clone(),
                );
                actions.insert(artifact.artifact_id.clone(), root);
            }
            if let ArtifactPayload::Widget(payload) = &artifact.payload
                && let Some(raw_ux) = payload.ux.as_value()
                && let Ok(ux) =
                    serde_json::to_value(raw_ux).and_then(serde_json::from_value::<WidgetUx>)
            {
                widgets.push(IndexedWidget {
                    envelope: artifact.clone(),
                    ux,
                });
            }
        }
        Self {
            consumption,
            object_by_artifact,
            property_types,
            actions_by_version,
            actions,
            widgets,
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
        if let Some(binding) = ux
            .action_bindings
            .iter()
            .find(|b| b.binding_id == action_id)
        {
            return self
                .actions_by_version
                .get(&(binding.action.id.clone(), binding.action.version.clone()));
        }
        if let Some(binding) = ux.action_bindings.iter().find(|b| b.action.id == action_id) {
            return self
                .actions_by_version
                .get(&(binding.action.id.clone(), binding.action.version.clone()));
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

    pub(super) fn implements_or_extends(&self, object_type: &str, targets: &[&str]) -> bool {
        let resolved = self.resolve_object_name(object_type);
        if targets.contains(&resolved.as_str()) {
            return true;
        }
        let mut obj_seen = BTreeSet::new();
        let mut iface_queue = VecDeque::new();
        let mut cursor = Some(resolved);
        while let Some(current) = cursor.take() {
            if !obj_seen.insert(current.clone()) {
                break;
            }
            if targets.contains(&current.as_str()) {
                return true;
            }
            if let Some(def) = self.consumption.object(&current) {
                for iface in &def.implements {
                    iface_queue.push_back(iface.as_str().to_owned());
                }
                cursor = def.extends.as_ref().map(|p| p.as_str().to_owned());
            }
        }
        let mut iface_seen = BTreeSet::new();
        while let Some(iface_name) = iface_queue.pop_front() {
            if !iface_seen.insert(iface_name.clone()) {
                continue;
            }
            if targets.contains(&iface_name.as_str()) {
                return true;
            }
            if let Some(iface_def) = self.consumption.interface(&iface_name) {
                for parent in &iface_def.extends {
                    iface_queue.push_back(parent.as_str().to_owned());
                }
            }
        }
        false
    }

    pub(super) fn property_type_of(
        &self,
        object_type: &str,
        property_id: &str,
        consumer_scope: &ScopeRef,
    ) -> Option<&PropertyType> {
        let resolved = self.resolve_object_name(object_type);
        let mut obj_seen = BTreeSet::new();
        let mut iface_queue = VecDeque::new();
        let mut cursor = if self.consumption.object(&resolved).is_none()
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
            if let Some(def) = self.consumption.object(&current) {
                if let Some(prop) = def.properties.iter().find(|p| p.id.as_str() == property_id) {
                    return Some(&prop.property_type);
                }
                if let Some(prop) = self
                    .consumption
                    .extensions_for_scope(consumer_scope)
                    .into_iter()
                    .filter(|ext| ext.target.as_str() == current)
                    .find_map(|ext| ext.properties.iter().find(|p| p.id.as_str() == property_id))
                {
                    return Some(&prop.property_type);
                }
                for iface in &def.implements {
                    iface_queue.push_back(iface.as_str().to_owned());
                }
                cursor = def.extends.as_ref().map(|p| p.as_str().to_owned());
            }
        }
        let mut iface_seen = BTreeSet::new();
        while let Some(iface_name) = iface_queue.pop_front() {
            if !iface_seen.insert(iface_name.clone()) {
                continue;
            }
            if let Some(iface_def) = self.consumption.interface(&iface_name) {
                if let Some(prop) = iface_def
                    .properties
                    .iter()
                    .find(|p| p.id.as_str() == property_id)
                {
                    return Some(&prop.property_type);
                }
                for parent in &iface_def.extends {
                    iface_queue.push_back(parent.as_str().to_owned());
                }
            }
        }
        None
    }

    pub(super) fn property_of(
        &self,
        object_type: &str,
        property_id: &str,
        consumer_scope: &ScopeRef,
    ) -> Option<&Property> {
        let resolved = self.resolve_object_name(object_type);
        let mut obj_seen = BTreeSet::new();
        let mut cursor = Some(resolved);
        while let Some(current) = cursor.take() {
            if !obj_seen.insert(current.clone()) {
                break;
            }
            if let Some(def) = self.consumption.object(&current) {
                if let Some(prop) = def.properties.iter().find(|p| p.id.as_str() == property_id) {
                    return Some(prop);
                }
                if let Some(prop) = self
                    .consumption
                    .extensions_for_scope(consumer_scope)
                    .into_iter()
                    .filter(|ext| ext.target.as_str() == current)
                    .find_map(|ext| ext.properties.iter().find(|p| p.id.as_str() == property_id))
                {
                    return Some(prop);
                }
                cursor = def.extends.as_ref().map(|p| p.as_str().to_owned());
            }
        }
        None
    }

    pub(super) fn object_measure_properties(
        &self,
        object_type: &str,
        consumer_scope: &ScopeRef,
    ) -> BTreeSet<String> {
        let resolved = self.resolve_object_name(object_type);
        let mut props = BTreeSet::new();
        let mut obj_seen = BTreeSet::new();
        let mut iface_queue = VecDeque::new();
        let mut cursor = Some(resolved);
        while let Some(current) = cursor.take() {
            if !obj_seen.insert(current.clone()) {
                break;
            }
            if let Some(def) = self.consumption.object(&current) {
                for prop in &def.properties {
                    if prop.currency_field.is_some()
                        || prop.semantic_unit.is_some()
                        || self.type_has_unit_or_currency(&prop.property_type, &mut BTreeSet::new())
                    {
                        props.insert(prop.id.as_str().to_owned());
                    }
                }
                for ext in self
                    .consumption
                    .extensions_for_scope(consumer_scope)
                    .into_iter()
                    .filter(|ext| ext.target.as_str() == current)
                {
                    for prop in &ext.properties {
                        if prop.currency_field.is_some()
                            || prop.semantic_unit.is_some()
                            || self.type_has_unit_or_currency(
                                &prop.property_type,
                                &mut BTreeSet::new(),
                            )
                        {
                            props.insert(prop.id.as_str().to_owned());
                        }
                    }
                }
                for iface in &def.implements {
                    iface_queue.push_back(iface.as_str().to_owned());
                }
                cursor = def.extends.as_ref().map(|p| p.as_str().to_owned());
            }
        }
        let mut iface_seen = BTreeSet::new();
        while let Some(iface_name) = iface_queue.pop_front() {
            if !iface_seen.insert(iface_name.clone()) {
                continue;
            }
            if let Some(iface_def) = self.consumption.interface(&iface_name) {
                for prop in &iface_def.properties {
                    if self.type_has_unit_or_currency(&prop.property_type, &mut BTreeSet::new()) {
                        props.insert(prop.id.as_str().to_owned());
                    }
                }
                for parent in &iface_def.extends {
                    iface_queue.push_back(parent.as_str().to_owned());
                }
            }
        }
        props
    }

    pub(super) fn is_measure_object(&self, object_type: &str, consumer_scope: &ScopeRef) -> bool {
        self.implements_or_extends(object_type, MEASURE_ANCESTORS)
            || !self
                .object_measure_properties(object_type, consumer_scope)
                .is_empty()
    }

    pub(super) fn measure_property_status(
        &self,
        object_type: &str,
        property_id: &str,
        consumer_scope: &ScopeRef,
    ) -> MeasurePropertyStatus {
        if self.implements_or_extends(object_type, MEASURE_ANCESTORS) {
            return MeasurePropertyStatus::RequiresUnitOrCurrency;
        }
        if let Some(prop) = self.property_of(object_type, property_id, consumer_scope)
            && (prop.currency_field.is_some() || prop.semantic_unit.is_some())
        {
            return MeasurePropertyStatus::RequiresUnitOrCurrency;
        }
        match self.property_type_of(object_type, property_id, consumer_scope) {
            Some(prop_type) => {
                if self.type_has_unit_or_currency(prop_type, &mut BTreeSet::new()) {
                    MeasurePropertyStatus::RequiresUnitOrCurrency
                } else {
                    MeasurePropertyStatus::Unitless
                }
            }
            None => MeasurePropertyStatus::UnknownProperty,
        }
    }

    fn type_has_unit_or_currency(
        &self,
        prop_type: &PropertyType,
        seen_refs: &mut BTreeSet<String>,
    ) -> bool {
        match prop_type {
            PropertyType::Decimal {
                unit,
                currency_source,
                per_unit,
                unit_source,
                ..
            } => {
                unit.is_some()
                    || currency_source.is_some()
                    || per_unit.is_some()
                    || !unit_source.is_empty()
            }
            PropertyType::DecimalBinding { .. } => true,
            PropertyType::Ref {
                name, unit_source, ..
            } => {
                if !unit_source.is_empty() || MEASURE_REF_NAMES.contains(&name.as_str()) {
                    return true;
                }
                if !seen_refs.insert(name.as_str().to_owned()) {
                    return false;
                }
                self.property_types.get(name.as_str()).is_some_and(|def| {
                    self.type_has_unit_or_currency(&def.property_type, seen_refs)
                })
            }
            PropertyType::Text { .. }
            | PropertyType::Integer { .. }
            | PropertyType::Boolean {}
            | PropertyType::Timestamp { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {}
            | PropertyType::Enum { .. }
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. } => false,
        }
    }

    fn is_temporal_endpoint_type(
        &self,
        prop_type: &PropertyType,
        seen_refs: &mut BTreeSet<String>,
    ) -> bool {
        match prop_type {
            PropertyType::Timestamp { .. } | PropertyType::Date {} => true,
            PropertyType::Ref { name, .. } => {
                if matches!(name.as_str(), "iso8601.timestamp" | "iso8601.date") {
                    return true;
                }
                if !seen_refs.insert(name.as_str().to_owned()) {
                    return false;
                }
                self.property_types.get(name.as_str()).is_some_and(|def| {
                    self.is_temporal_endpoint_type(&def.property_type, seen_refs)
                })
            }
            PropertyType::Text { .. }
            | PropertyType::Integer { .. }
            | PropertyType::Decimal { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Boolean {}
            | PropertyType::Duration {}
            | PropertyType::Enum { .. }
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. } => false,
        }
    }

    pub(super) fn is_interval_object(&self, object_type: &str, consumer_scope: &ScopeRef) -> bool {
        if self.implements_or_extends(object_type, INTERVAL_ANCESTORS) {
            return true;
        }
        let has_starts_ends = self
            .property_type_of(object_type, "starts_at", consumer_scope)
            .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()))
            && self
                .property_type_of(object_type, "ends_at", consumer_scope)
                .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()));
        let has_start_end = self
            .property_type_of(object_type, "start_at", consumer_scope)
            .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()))
            && self
                .property_type_of(object_type, "end_at", consumer_scope)
                .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()));
        has_starts_ends || has_start_end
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
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|c| c.get("bindings"))
        .and_then(norn_ir::JsonValue::as_array)
    {
        let (mut consume, mut pin, mut produce) = (None, None, None);
        for binding in bindings.iter().filter_map(norn_ir::JsonValue::as_object) {
            let Some(object_type) = binding
                .get("objectType")
                .and_then(norn_ir::JsonValue::as_string)
            else {
                continue;
            };
            match binding.get("mode").and_then(norn_ir::JsonValue::as_string) {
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
    act.get("writes")
        .and_then(norn_ir::JsonValue::as_array)
        .and_then(|writes| {
            writes.iter().find_map(|write| {
                write
                    .as_object()
                    .and_then(|obj| obj.get("objectType"))
                    .and_then(norn_ir::JsonValue::as_string)
            })
        })
}

#[cfg(test)] #[rustfmt::skip] mod tests { #[test] fn v2_action_root_target_object_table() -> Result<(), Box<dyn std::error::Error>> { let pool = super::OntologyPool::build(std::iter::empty()); for (w, ext, want) in [(serde_json::json!([]), Some(serde_json::json!({"norn.v2/1.0.0":{"action":{"contract":{"bindings":[{"mode":"produce","name":"c","objectType":"acme.Count"},{"mode":"consume","name":"s","objectType":"acme.Shift"}]}}}})), Some("acme.Shift")), (serde_json::json!([]), Some(serde_json::json!({"norn.v2/1.0.0":{"action":{"writes":[{"objectType":"acme.Bin","property":"qty"}]}}})), Some("acme.Bin")), (serde_json::json!([{"entityKind":"acme.Ord.entity","change":"created"}]), None, Some("acme.Ord")), (serde_json::json!([]), None, None)] { let mut p = serde_json::json!({"actionId":"acme.a","scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"writes":w}); if let Some(e) = ext { p["extensions"] = e; } assert_eq!(pool.action_root_target_object(&serde_json::from_value(p)?).as_deref(), want); } Ok(()) } }
