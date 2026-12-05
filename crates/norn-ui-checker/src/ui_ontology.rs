//! Ring-1 capability-gated UI-to-backend ontology anchoring checks.
//!
//! Pure, deterministic validation of `WidgetUx.semanticAnchors` and displayed
//! substructural objects against the scope-visible backend L1/L2 ontology,
//! keeping visual craft and layout 100% opaque:
//!
//! 1. `widget.ontology.unanchored_measure`
//! 2. `widget.ontology.unanchored_interval`
//! 3. `widget.ontology.approval_sod_bypass`
//! 4. `widget.ontology.substructural_double_fire`
//! 5. `widget.ontology.linear_orphan`
//! 6. `widget.ontology.lifecycle_incomplete`
//! 7. `widget.ontology.provenance_missing`

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_checker::consumption::{ConsumptionIndex, reachable_states};
use norn_checker::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactPayload, ConsumptionMode,
    EntityRoot, Lifecycle, PropertyType, PropertyTypeDef, UiSemanticAnchor, WidgetUx,
};

/// Stable Ring-1 `widget.ontology.*` (T3) diagnostic codes.
pub mod codes {
    /// A `MeasureDisplay` on a unit/currency-bearing or `core.Measure` property omits `bindsUnitOrCurrency`.
    pub const UNANCHORED_MEASURE: &str = "widget.ontology.unanchored_measure";
    /// An `IntervalView` on `core.TimeInterval` or an interval-bearing object omits required bounds, timezone, or order validation.
    pub const UNANCHORED_INTERVAL: &str = "widget.ontology.unanchored_interval";
    /// An `ApprovalGate` on `gov.Approval` omits separation-of-duties gating or resolution paths.
    pub const APPROVAL_SOD_BYPASS: &str = "widget.ontology.approval_sod_bypass";
    /// An `ActionTrigger` targeting an `affine` or `linear` object violates substructural double-fire guards.
    pub const SUBSTRUCTURAL_DOUBLE_FIRE: &str = "widget.ontology.substructural_double_fire";
    /// A widget displaying a `linear` object omits a discharge `ActionTrigger` for a reachable non-terminal state.
    pub const LINEAR_ORPHAN: &str = "widget.ontology.linear_orphan";
    /// A `LifecycleBadge` omits one or more reachable states of the bound backend lifecycle.
    pub const LIFECYCLE_INCOMPLETE: &str = "widget.ontology.lifecycle_incomplete";
    /// A `ProvenanceTrigger` bound to `core.Observation` or `core.Evidence` omits `exposesLineageAffordance`.
    pub const PROVENANCE_MISSING: &str = "widget.ontology.provenance_missing";
}

const MEASURE_ANCESTORS: &[&str] = &["core.Measure"];
const INTERVAL_ANCESTORS: &[&str] = &[
    "core.TimeInterval",
    "time.WorkingWindow",
    "time.MaterializedWindow",
];
const APPROVAL_ANCESTORS: &[&str] = &["gov.Approval"];
const PROVENANCE_ANCESTORS: &[&str] = &[
    "core.Observation",
    "core.Evidence",
    "norn.SourceEvidence",
    "norn.SourceDocument",
];
const MEASURE_REF_NAMES: &[&str] = &["core.money_amount", "core.quantity", "core.measure_value"];

struct OntologyPool {
    consumption: ConsumptionIndex,
    object_by_artifact: BTreeMap<String, String>,
    property_types: BTreeMap<String, PropertyTypeDef>,
    actions: BTreeMap<String, ActionRoot>,
}

impl OntologyPool {
    fn build(pool: &[ArtifactEnvelope]) -> Self {
        let consumption = ConsumptionIndex::build(pool, &[]);
        let mut object_by_artifact = BTreeMap::new();
        let mut property_types = BTreeMap::new();
        let mut actions = BTreeMap::new();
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
                actions.insert(artifact.artifact_id.clone(), root);
            }
        }
        Self {
            consumption,
            object_by_artifact,
            property_types,
            actions,
        }
    }

    fn resolve_object_name(&self, raw: &str) -> String {
        if let Some(mapped) = self.object_by_artifact.get(raw) {
            return mapped.clone();
        }
        if self.consumption.object(raw).is_some() {
            return raw.to_owned();
        }
        raw.strip_suffix(".entity").unwrap_or(raw).to_owned()
    }

    fn resolve_action<'a>(&'a self, ux: &WidgetUx, action_id: &str) -> Option<&'a ActionRoot> {
        for binding in &ux.action_bindings {
            if binding.binding_id == action_id
                && let Some(root) = self.actions.get(&binding.action.id)
            {
                return Some(root);
            }
        }
        for binding in &ux.action_bindings {
            if binding.action.id == action_id
                && let Some(root) = self.actions.get(&binding.action.id)
            {
                return Some(root);
            }
        }
        self.actions.get(action_id)
    }

    fn action_target_object(&self, ux: &WidgetUx, action_id: &str) -> Option<String> {
        let root = self.resolve_action(ux, action_id)?;
        self.action_root_target_object(root)
    }

    fn action_root_target_object(&self, root: &ActionRoot) -> Option<String> {
        let program = root.effect_program.as_ref()?;
        let kind = match program {
            ActionEffectProgram::UpsertInputObject { object_kind, .. }
            | ActionEffectProgram::FireTransition { object_kind, .. }
            | ActionEffectProgram::MutateParentWithRows { object_kind, .. } => object_kind,
        };
        Some(self.resolve_object_name(kind))
    }

    fn is_subtype_of(&self, candidate: &str, ancestor: &str) -> bool {
        self.consumption
            .object_lineage_names(candidate)
            .iter()
            .any(|name| name == ancestor)
    }

    fn implements_or_extends(&self, object_type: &str, targets: &[&str]) -> bool {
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

    fn property_type_of(&self, object_type: &str, property_id: &str) -> Option<&PropertyType> {
        let resolved = self.resolve_object_name(object_type);
        let mut obj_seen = BTreeSet::new();
        let mut iface_queue = VecDeque::new();
        let mut cursor = Some(resolved);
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
                    .extensions()
                    .iter()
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

    fn property_requires_unit_or_currency(&self, object_type: &str, property_id: &str) -> bool {
        if self.implements_or_extends(object_type, MEASURE_ANCESTORS) {
            return true;
        }
        let Some(prop_type) = self.property_type_of(object_type, property_id) else {
            return false;
        };
        self.type_has_unit_or_currency(prop_type, &mut BTreeSet::new())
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

    fn is_interval_object(&self, object_type: &str) -> bool {
        if self.implements_or_extends(object_type, INTERVAL_ANCESTORS) {
            return true;
        }
        let has_starts_ends = self
            .property_type_of(object_type, "starts_at")
            .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()))
            && self
                .property_type_of(object_type, "ends_at")
                .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()));
        let has_start_end = self
            .property_type_of(object_type, "start_at")
            .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()))
            && self
                .property_type_of(object_type, "end_at")
                .is_some_and(|ty| self.is_temporal_endpoint_type(ty, &mut BTreeSet::new()));
        has_starts_ends || has_start_end
    }
}

struct CheckCtx<'a> {
    owner: &'a ArtifactEnvelope,
    ux: &'a WidgetUx,
    ontology: &'a OntologyPool,
    findings: Vec<Diagnostic>,
}

impl CheckCtx<'_> {
    fn push(&mut self, code: &str, pointer: &str, message: String) {
        self.findings.push(Diagnostic {
            witness: None,
            code: DiagnosticCode::new(code),
            severity: DiagnosticSeverity::Error,
            message,
            span: Some(Span::pointer(pointer)),
            artifact_id: Some(self.owner.artifact_id.clone()),
            remediation: Some(DiagnosticRemediation::FixDefinition),
        });
    }

    fn check_anchor(&mut self, index: usize, anchor: &UiSemanticAnchor) {
        let pointer = format!("/payload/ux/semanticAnchors/{index}");
        match anchor {
            UiSemanticAnchor::MeasureDisplay {
                slot,
                object_type,
                property,
                binds_unit_or_currency,
            } => self.check_measure(
                &pointer,
                slot,
                object_type,
                property,
                *binds_unit_or_currency,
            ),
            UiSemanticAnchor::IntervalView {
                slot,
                object_type,
                binds_start,
                binds_end,
                binds_timezone,
                validates_order,
            } => self.check_interval(
                &pointer,
                slot,
                object_type,
                (*binds_start, *binds_end, *binds_timezone, *validates_order),
            ),
            UiSemanticAnchor::ApprovalGate {
                slot,
                object_type,
                enforces_sod_in_enabled_when,
                exposes_approve,
                exposes_refuse_or_return,
            } => self.check_approval(
                &pointer,
                slot,
                object_type,
                (
                    *enforces_sod_in_enabled_when,
                    *exposes_approve,
                    *exposes_refuse_or_return,
                ),
            ),
            UiSemanticAnchor::ActionTrigger {
                slot,
                action_id,
                object_type,
                binds_idempotency_key,
                locks_on_pending,
                locks_on_terminal,
                resets_to_idle_after_success,
            } => self.check_action_trigger(
                &pointer,
                slot,
                action_id,
                object_type.as_deref(),
                (
                    *binds_idempotency_key,
                    *locks_on_pending,
                    *locks_on_terminal,
                    *resets_to_idle_after_success,
                ),
            ),
            UiSemanticAnchor::LifecycleBadge {
                slot,
                object_type,
                lifecycle_property,
                covered_states,
            } => self.check_lifecycle_badge(
                &pointer,
                slot,
                object_type,
                lifecycle_property,
                covered_states,
            ),
            UiSemanticAnchor::ProvenanceTrigger {
                slot,
                object_type,
                exposes_lineage_affordance,
            } => self.check_provenance(&pointer, slot, object_type, *exposes_lineage_affordance),
        }
    }

    fn check_measure(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        property: &str,
        binds_unit_or_currency: bool,
    ) {
        if !binds_unit_or_currency
            && self
                .ontology
                .property_requires_unit_or_currency(object_type, property)
        {
            self.push(
                codes::UNANCHORED_MEASURE,
                pointer,
                format!(
                    "widget slot {slot:?} renders measure property {property:?} on {object_type:?} without binding its unit or currency"
                ),
            );
        }
    }

    fn check_provenance(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        exposes_lineage_affordance: bool,
    ) {
        if !exposes_lineage_affordance
            && self
                .ontology
                .implements_or_extends(object_type, PROVENANCE_ANCESTORS)
        {
            self.push(
                codes::PROVENANCE_MISSING,
                pointer,
                format!(
                    "widget provenance slot {slot:?} bound to {object_type:?} omits an inspectable lineage affordance"
                ),
            );
        }
    }

    fn check_interval(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        flags: (bool, bool, bool, bool),
    ) {
        if !self.ontology.is_interval_object(object_type) {
            return;
        }
        let (binds_start, binds_end, binds_timezone, validates_order) = flags;
        let mut missing = Vec::new();
        if !binds_start {
            missing.push("bindsStart");
        }
        if !binds_end {
            missing.push("bindsEnd");
        }
        if !binds_timezone {
            missing.push("bindsTimezone");
        }
        if !validates_order {
            missing.push("validatesOrder");
        }
        if !missing.is_empty() {
            self.push(
                codes::UNANCHORED_INTERVAL,
                pointer,
                format!(
                    "widget slot {slot:?} binds interval object type {object_type:?} but omits {}",
                    missing.join(", "),
                ),
            );
        }
    }

    fn check_approval(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        flags: (bool, bool, bool),
    ) {
        if !self
            .ontology
            .implements_or_extends(object_type, APPROVAL_ANCESTORS)
        {
            return;
        }
        let (enforces_sod, exposes_approve, exposes_refuse_or_return) = flags;
        let mut missing = Vec::new();
        if !enforces_sod {
            missing.push("enforcesSodInEnabledWhen");
        }
        if !exposes_approve {
            missing.push("exposesApprove");
        }
        if !exposes_refuse_or_return {
            missing.push("exposesRefuseOrReturn");
        }
        if !missing.is_empty() {
            self.push(
                codes::APPROVAL_SOD_BYPASS,
                pointer,
                format!(
                    "widget approval slot {slot:?} on {object_type:?} omits {}",
                    missing.join(", "),
                ),
            );
        }
    }

    fn check_action_trigger(
        &mut self,
        pointer: &str,
        slot: &str,
        action_id: &str,
        declared_object_type: Option<&str>,
        flags: (bool, bool, bool, bool),
    ) {
        let action_target = self.ontology.action_target_object(self.ux, action_id);
        let declared = declared_object_type.map(|raw| self.ontology.resolve_object_name(raw));
        let (target_name, effective, incompatible_decl) = match (action_target, declared) {
            (Some(act_target), Some(decl)) => {
                if self.ontology.is_subtype_of(&decl, &act_target) {
                    let eff = self
                        .ontology
                        .consumption
                        .effective_object_consumption(&decl)
                        .max(
                            self.ontology
                                .consumption
                                .effective_object_consumption(&act_target),
                        );
                    (decl, eff, None)
                } else {
                    let eff = self
                        .ontology
                        .consumption
                        .effective_object_consumption(&act_target)
                        .max(
                            self.ontology
                                .consumption
                                .effective_object_consumption(&decl),
                        );
                    (act_target.clone(), eff, Some((decl, act_target)))
                }
            }
            (Some(act_target), None) => {
                let eff = self
                    .ontology
                    .consumption
                    .effective_object_consumption(&act_target);
                (act_target, eff, None)
            }
            (None, Some(decl)) => {
                let eff = self
                    .ontology
                    .consumption
                    .effective_object_consumption(&decl);
                (decl, eff, None)
            }
            (None, None) => return,
        };
        if effective < ConsumptionMode::Affine {
            return;
        }
        let (binds_idempotency, locks_pending, locks_terminal, resets_to_idle) = flags;
        let mut violations = Vec::new();
        if let Some((decl, act_target)) = incompatible_decl {
            violations.push(format!(
                "declared objectType {decl:?} is incompatible with action target {act_target:?}"
            ));
        }
        if !binds_idempotency {
            violations.push("bindsIdempotencyKey".to_owned());
        }
        if !locks_pending {
            violations.push("locksOnPending".to_owned());
        }
        if !locks_terminal {
            violations.push("locksOnTerminal".to_owned());
        }
        if resets_to_idle {
            violations.push("resetsToIdleAfterSuccess must be false".to_owned());
        }
        if !violations.is_empty() {
            self.push(
                codes::SUBSTRUCTURAL_DOUBLE_FIRE,
                pointer,
                format!(
                    "widget action slot {slot:?} ({action_id:?}) targets {:?} object type {target_name:?} with unsafe double-fire settings: {}",
                    effective.as_str(),
                    violations.join(", "),
                ),
            );
        }
    }

    fn check_lifecycle_badge(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        lifecycle_property: &str,
        covered_states: &[String],
    ) {
        let resolved = self.ontology.resolve_object_name(object_type);
        let lifecycles = self.ontology.consumption.effective_lifecycles(&resolved);
        let Some((_, lifecycle)) = lifecycles
            .iter()
            .find(|(prop, _)| prop.as_str() == lifecycle_property)
        else {
            self.push(
                codes::LIFECYCLE_INCOMPLETE,
                pointer,
                format!(
                    "widget lifecycle badge slot {slot:?} references unknown lifecycle {lifecycle_property:?} on {resolved:?}",
                ),
            );
            return;
        };
        let covered: BTreeSet<&str> = covered_states.iter().map(String::as_str).collect();
        let missing: Vec<&str> = reachable_states(lifecycle)
            .into_iter()
            .filter(|state| !covered.contains(state))
            .collect();
        if !missing.is_empty() {
            self.push(
                codes::LIFECYCLE_INCOMPLETE,
                pointer,
                format!(
                    "widget lifecycle badge slot {slot:?} on {resolved:?}.{lifecycle_property:?} omits reachable states: {}",
                    missing.join(", "),
                ),
            );
        }
    }

    fn displayed_linear_objects(&self) -> BTreeMap<String, String> {
        let mut displayed_linear: BTreeMap<String, String> = BTreeMap::new();
        for (index, binding) in self.ux.data_bindings.iter().enumerate() {
            let name = self.ontology.resolve_object_name(&binding.object.id);
            if self
                .ontology
                .consumption
                .effective_object_consumption(&name)
                == ConsumptionMode::Linear
            {
                displayed_linear
                    .entry(name)
                    .or_insert_with(|| format!("/payload/ux/dataBindings/{index}"));
            }
        }
        for (index, anchor) in self.ux.semantic_anchors.iter().enumerate() {
            let displayed = match anchor {
                UiSemanticAnchor::MeasureDisplay { object_type, .. }
                | UiSemanticAnchor::IntervalView { object_type, .. }
                | UiSemanticAnchor::ApprovalGate { object_type, .. }
                | UiSemanticAnchor::LifecycleBadge { object_type, .. }
                | UiSemanticAnchor::ProvenanceTrigger { object_type, .. } => {
                    Some(object_type.as_str())
                }
                UiSemanticAnchor::ActionTrigger { .. } => None,
            };
            if let Some(raw) = displayed {
                let name = self.ontology.resolve_object_name(raw);
                if self
                    .ontology
                    .consumption
                    .effective_object_consumption(&name)
                    == ConsumptionMode::Linear
                {
                    displayed_linear
                        .entry(name)
                        .or_insert_with(|| format!("/payload/ux/semanticAnchors/{index}"));
                }
            }
        }
        displayed_linear
    }

    fn check_linear_orphans(&mut self) {
        for (object_name, pointer) in self.displayed_linear_objects() {
            let lifecycles = self.ontology.consumption.effective_lifecycles(&object_name);
            let lineage: BTreeSet<String> = self
                .ontology
                .consumption
                .object_lineage_names(&object_name)
                .into_iter()
                .collect();
            let triggers = triggers_for_lineage(self.ux, self.ontology, &lineage);
            for (prop_id, lifecycle) in &lifecycles {
                let terminals: BTreeSet<&str> =
                    lifecycle.terminal.iter().map(String::as_str).collect();
                let mut discharged_transitions: BTreeSet<String> = BTreeSet::new();
                for root in &triggers {
                    if let Some(ActionEffectProgram::FireTransition {
                        object_kind,
                        lifecycle: fired_prop,
                        transition,
                        ..
                    }) = &root.effect_program
                    {
                        let fired_target = self.ontology.resolve_object_name(object_kind);
                        if lineage.contains(&fired_target) && fired_prop == prop_id {
                            discharged_transitions.insert(transition.as_str().to_owned());
                        }
                    }
                }
                let can_discharge = reverse_reachable_from_terminals(
                    lifecycle,
                    &terminals,
                    &discharged_transitions,
                );
                let stranded: Vec<&str> = reachable_states(lifecycle)
                    .into_iter()
                    .filter(|state| !terminals.contains(state) && !can_discharge.contains(state))
                    .collect();
                if !stranded.is_empty() {
                    self.push(
                        codes::LINEAR_ORPHAN,
                        &pointer,
                        format!(
                            "widget displays linear object type {object_name:?} lifecycle {:?} with reachable non-terminal states lacking a widget discharge path to a terminal state: {}",
                            prop_id.as_str(),
                            stranded.join(", "),
                        ),
                    );
                }
            }
        }
    }
}

fn reverse_reachable_from_terminals<'a>(
    lifecycle: &'a Lifecycle,
    terminals: &BTreeSet<&'a str>,
    discharged_transitions: &BTreeSet<String>,
) -> BTreeSet<&'a str> {
    let mut visited: BTreeSet<&'a str> = terminals.iter().copied().collect();
    let mut queue: VecDeque<&'a str> = terminals.iter().copied().collect();
    while let Some(target) = queue.pop_front() {
        for tr in &lifecycle.transitions {
            if tr.to.as_str() == target && discharged_transitions.contains(tr.id.as_str()) {
                for src in &tr.from {
                    if visited.insert(src.as_str()) {
                        queue.push_back(src.as_str());
                    }
                }
            }
        }
    }
    visited
}

fn triggers_for_lineage<'a>(
    ux: &'a WidgetUx,
    ontology: &'a OntologyPool,
    lineage: &BTreeSet<String>,
) -> Vec<&'a ActionRoot> {
    ux.semantic_anchors
        .iter()
        .filter_map(|anchor| match anchor {
            UiSemanticAnchor::ActionTrigger {
                action_id,
                object_type,
                ..
            } => {
                let root = ontology.resolve_action(ux, action_id)?;
                let action_target = ontology.action_root_target_object(root)?;
                if !lineage.contains(&action_target) {
                    return None;
                }
                if let Some(raw_decl) = object_type.as_deref() {
                    let decl = ontology.resolve_object_name(raw_decl);
                    if !ontology.is_subtype_of(&decl, &action_target) || !lineage.contains(&decl) {
                        return None;
                    }
                }
                Some(root)
            }
            UiSemanticAnchor::MeasureDisplay { .. }
            | UiSemanticAnchor::IntervalView { .. }
            | UiSemanticAnchor::ApprovalGate { .. }
            | UiSemanticAnchor::LifecycleBadge { .. }
            | UiSemanticAnchor::ProvenanceTrigger { .. } => None,
        })
        .collect()
}

/// Check Ring-1 UI-to-backend ontology anchoring laws for one widget UX contract.
#[must_use]
pub fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    pool: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let ontology = OntologyPool::build(pool);
    let mut ctx = CheckCtx {
        owner,
        ux,
        ontology: &ontology,
        findings: Vec::new(),
    };
    for (index, anchor) in ux.semantic_anchors.iter().enumerate() {
        ctx.check_anchor(index, anchor);
    }
    ctx.check_linear_orphans();
    ctx.findings
}
