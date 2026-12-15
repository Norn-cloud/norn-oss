//! Indexed ontology pool for Ring-1 UI semantic anchor validation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_checker::consumption::ConsumptionIndex;
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, ArtifactPayload, EntityRoot,
    JsonValue, Property, PropertyType, PropertyTypeDef, ScopeRef, WidgetUx,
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
        let (mut object_by_artifact, mut property_types) = (BTreeMap::new(), BTreeMap::new());
        let (mut actions_by_version, mut actions) = (BTreeMap::new(), BTreeMap::new());
        let mut widgets = Vec::new();
        for artifact in pool {
            match &artifact.payload {
                ArtifactPayload::Entity(payload) => {
                    if let Ok(root) = serde_json::to_value(payload.to_json_value())
                        .and_then(serde_json::from_value::<EntityRoot>)
                    {
                        if let EntityRoot::V2(ent) = root {
                            object_by_artifact.insert(
                                artifact.artifact_id.clone(),
                                ent.object_type.name.as_str().to_owned(),
                            );
                        } else if let EntityRoot::V2PropertyTypes(cat) = root {
                            for def in cat.property_types {
                                property_types.insert(def.name.as_str().to_owned(), def);
                            }
                        }
                    }
                }
                ArtifactPayload::Action(payload) => {
                    if let Ok(root) = serde_json::to_value(payload.to_json_value())
                        .and_then(serde_json::from_value::<ActionRoot>)
                    {
                        actions_by_version.insert(
                            (artifact.artifact_id.clone(), artifact.version.clone()),
                            root.clone(),
                        );
                        actions.insert(artifact.artifact_id.clone(), root);
                    }
                }
                ArtifactPayload::Widget(payload) => {
                    if let Some(raw_ux) = payload.ux.as_value()
                        && let Ok(ux) = serde_json::to_value(raw_ux)
                            .and_then(serde_json::from_value::<WidgetUx>)
                    {
                        widgets.push(IndexedWidget {
                            envelope: artifact.clone(),
                            ux,
                        });
                    }
                }
                ArtifactPayload::Relation(_)
                | ArtifactPayload::Derived(_)
                | ArtifactPayload::Rule(_)
                | ArtifactPayload::Connector(_)
                | ArtifactPayload::Customization(_)
                | ArtifactPayload::Setting(_)
                | ArtifactPayload::BusinessPack(_)
                | ArtifactPayload::Policy(_)
                | ArtifactPayload::SourceSchema(_)
                | ArtifactPayload::Mapping(_)
                | ArtifactPayload::Law(_)
                | ArtifactPayload::DefinedConcept(_)
                | ArtifactPayload::Labels(_)
                | ArtifactPayload::Model(_) => {}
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
        if let Some(bnd) = ux
            .action_bindings
            .iter()
            .find(|bn| bn.binding_id == action_id)
            .or_else(|| {
                ux.action_bindings
                    .iter()
                    .find(|bn| bn.action.id == action_id)
            })
        {
            return self
                .actions_by_version
                .get(&(bnd.action.id.clone(), bnd.action.version.clone()));
        }
        if let Some(dep) = owner
            .dependencies
            .iter()
            .find(|dp| dp.kind == ArtifactKind::Action && dp.artifact_id == action_id)
            && let Some(ver) = dep.version.as_deref()
        {
            return self
                .actions_by_version
                .get(&(action_id.to_owned(), ver.to_owned()));
        }
        self.actions.get(action_id)
    }

    pub(super) fn resolve_action_by_ref(&self, id: &str, version: &str) -> Option<&ActionRoot> {
        self.actions_by_version
            .get(&(id.to_owned(), version.to_owned()))
            .or_else(|| self.actions.get(id))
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
            .or_else(|| root.writes.first().map(|wr| wr.entity_kind.as_str()))?;
        Some(self.resolve_object_name(kind))
    }

    pub(super) fn is_subtype_of(&self, candidate: &str, ancestor: &str) -> bool {
        self.consumption
            .object_lineage_names(candidate)
            .iter()
            .any(|nm| nm == ancestor)
    }

    /// Unified BFS over an object's `extends` chain and transitive `implements` interfaces.
    fn lineage_chain(&self, object_type: &str) -> (Vec<String>, Vec<String>) {
        let resolved = self.resolve_object_name(object_type);
        let (mut objs, mut ifaces, mut obj_seen, mut iface_seen) =
            (Vec::new(), Vec::new(), BTreeSet::new(), BTreeSet::new());
        let mut iface_q = VecDeque::new();
        let mut cursor = if self.consumption.object(&resolved).is_none()
            && self.consumption.interface(&resolved).is_some()
        {
            iface_q.push_back(resolved);
            None
        } else {
            Some(resolved)
        };
        while let Some(cur) = cursor.take() {
            if !obj_seen.insert(cur.clone()) {
                break;
            }
            if let Some(def) = self.consumption.object(&cur) {
                iface_q.extend(def.implements.iter().map(|nm| nm.as_str().to_owned()));
                cursor = def.extends.as_ref().map(|nm| nm.as_str().to_owned());
            }
            objs.push(cur);
        }
        while let Some(iname) = iface_q.pop_front() {
            if !iface_seen.insert(iname.clone()) {
                continue;
            }
            if let Some(def) = self.consumption.interface(&iname) {
                iface_q.extend(def.extends.iter().map(|nm| nm.as_str().to_owned()));
            }
            ifaces.push(iname);
        }
        (objs, ifaces)
    }

    pub(super) fn implements_or_extends(&self, object_type: &str, targets: &[&str]) -> bool {
        let target_set: BTreeSet<&str> = targets.iter().copied().collect();
        let (objs, ifaces) = self.lineage_chain(object_type);
        objs.iter()
            .chain(&ifaces)
            .any(|nm| BTreeSet::contains(&target_set, nm.as_str()))
    }

    pub(super) fn property_of(
        &self,
        object_type: &str,
        property_id: &str,
        scope: &ScopeRef,
    ) -> Option<&Property> {
        let (objs, _) = self.lineage_chain(object_type);
        let exts = self.consumption.extensions_for_scope(scope);
        for cur in &objs {
            if let Some(def) = self.consumption.object(cur)
                && let Some(prop) = find_prop(&def.properties, property_id)
            {
                return Some(prop);
            }
            for ext in &exts {
                if ext.target.as_str() == cur
                    && let Some(prop) = find_prop(&ext.properties, property_id)
                {
                    return Some(prop);
                }
            }
        }
        None
    }

    pub(super) fn property_type_of(
        &self,
        object_type: &str,
        property_id: &str,
        scope: &ScopeRef,
    ) -> Option<&PropertyType> {
        if let Some(prop) = self.property_of(object_type, property_id, scope) {
            return Some(&prop.property_type);
        }
        let (_, ifaces) = self.lineage_chain(object_type);
        for iname in &ifaces {
            if let Some(def) = self.consumption.interface(iname)
                && let Some(prop) = find_iface_prop(&def.properties, property_id)
            {
                return Some(&prop.property_type);
            }
        }
        None
    }

    pub(super) fn object_measure_properties(
        &self,
        object_type: &str,
        scope: &ScopeRef,
    ) -> BTreeSet<String> {
        let (objs, ifaces) = self.lineage_chain(object_type);
        let exts = self.consumption.extensions_for_scope(scope);
        let mut props = BTreeSet::new();
        let mut scan = |list: &[Property]| {
            for prop in list {
                if self.prop_requires_unit(prop) {
                    props.insert(prop.id.as_str().to_owned());
                }
            }
        };
        for cur in &objs {
            if let Some(def) = self.consumption.object(cur) {
                scan(&def.properties);
            }
            for ext in &exts {
                if ext.target.as_str() == cur {
                    scan(&ext.properties);
                }
            }
        }
        for iname in &ifaces {
            if let Some(def) = self.consumption.interface(iname) {
                for prop in &def.properties {
                    if self.type_has_unit_or_currency(&prop.property_type, &mut BTreeSet::new()) {
                        props.insert(prop.id.as_str().to_owned());
                    }
                }
            }
        }
        props
    }

    fn prop_requires_unit(&self, prop: &Property) -> bool {
        prop.currency_field.is_some()
            || prop.semantic_unit.is_some()
            || self.type_has_unit_or_currency(&prop.property_type, &mut BTreeSet::new())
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
        property_id: &str,
        scope: &ScopeRef,
    ) -> MeasurePropertyStatus {
        if self.implements_or_extends(object_type, MEASURE_ANCESTORS) {
            return MeasurePropertyStatus::RequiresUnitOrCurrency;
        }
        if let Some(prop) = self.property_of(object_type, property_id, scope)
            && (prop.currency_field.is_some() || prop.semantic_unit.is_some())
        {
            return MeasurePropertyStatus::RequiresUnitOrCurrency;
        }
        match self.property_type_of(object_type, property_id, scope) {
            Some(ty) if self.type_has_unit_or_currency(ty, &mut BTreeSet::new()) => {
                MeasurePropertyStatus::RequiresUnitOrCurrency
            }
            Some(_) => MeasurePropertyStatus::Unitless,
            None => MeasurePropertyStatus::UnknownProperty,
        }
    }

    fn type_has_unit_or_currency(&self, ty: &PropertyType, seen: &mut BTreeSet<String>) -> bool {
        if let PropertyType::Decimal {
            unit,
            currency_source,
            per_unit,
            unit_source,
            ..
        } = ty
        {
            unit.is_some()
                || currency_source.is_some()
                || per_unit.is_some()
                || !unit_source.is_empty()
        } else if matches!(ty, PropertyType::DecimalBinding { .. }) {
            true
        } else if let PropertyType::Ref {
            name, unit_source, ..
        } = ty
        {
            !unit_source.is_empty()
                || MEASURE_REF_NAMES.contains(&name.as_str())
                || (seen.insert(name.as_str().to_owned())
                    && self.property_types.get(name.as_str()).is_some_and(|def| {
                        self.type_has_unit_or_currency(&def.property_type, seen)
                    }))
        } else {
            false
        }
    }

    fn is_temporal_endpoint_type(&self, ty: &PropertyType, seen: &mut BTreeSet<String>) -> bool {
        if matches!(ty, PropertyType::Timestamp { .. } | PropertyType::Date {}) {
            true
        } else if let PropertyType::Ref { name, .. } = ty {
            matches!(name.as_str(), "iso8601.timestamp" | "iso8601.date")
                || (seen.insert(name.as_str().to_owned())
                    && self.property_types.get(name.as_str()).is_some_and(|def| {
                        self.is_temporal_endpoint_type(&def.property_type, seen)
                    }))
        } else {
            false
        }
    }

    pub(super) fn is_interval_object(&self, object_type: &str, scope: &ScopeRef) -> bool {
        if self.implements_or_extends(object_type, INTERVAL_ANCESTORS) {
            return true;
        }
        let has = |first, second| {
            self.property_type_of(object_type, first, scope)
                .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()))
                && self
                    .property_type_of(object_type, second, scope)
                    .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()))
        };
        has("starts_at", "ends_at") || has("start_at", "end_at")
    }
}

fn find_prop<'a>(props: &'a [Property], id: &str) -> Option<&'a Property> {
    props.iter().find(|pr| pr.id.as_str() == id)
}

fn find_iface_prop<'a>(
    props: &'a [norn_ir::InterfaceProperty],
    id: &str,
) -> Option<&'a norn_ir::InterfaceProperty> {
    props.iter().find(|pr| pr.id.as_str() == id)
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
        .and_then(|ct| ct.get("bindings"))
        .and_then(JsonValue::as_array)
    {
        let (mut consume, mut pin, mut produce) = (None, None, None);
        for bnd in bindings.iter().filter_map(JsonValue::as_object) {
            let Some(ot) = bnd.get("objectType").and_then(JsonValue::as_string) else {
                continue;
            };
            if let Some(mode) = bnd.get("mode").and_then(JsonValue::as_string) {
                match mode {
                    "consume" if consume.is_none() => consume = Some(ot),
                    "pin" if pin.is_none() => pin = Some(ot),
                    "produce" if produce.is_none() => produce = Some(ot),
                    _ => {}
                }
            }
        }
        if let Some(found) = consume.or(pin).or(produce) {
            return Some(found);
        }
    }
    act.get("writes")
        .and_then(JsonValue::as_array)?
        .iter()
        .find_map(|wr| wr.as_object()?.get("objectType")?.as_string())
}
