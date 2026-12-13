//! Reverse trait coverage (`widget.ontology.unbound_trait`) and raw value
//! escape detection (`widget.ontology.raw_value_escape`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::{
    ConsumptionMode, UiSemanticAnchor, WidgetCatalogEntry, WidgetComponent, WidgetNode,
    WidgetOverrideValue, WidgetTrust, WidgetUx, WidgetViewSubject,
};

use super::pool::OntologyPool;
use super::{APPROVAL_ANCESTORS, CheckCtx, PROVENANCE_ANCESTORS, codes};

const RAW_PAYLOAD_TOKENS: &[&str] = &["rawPayload", "raw_payload", "$raw"];
const COLLECTION_TOKENS: &[&str] = &[
    "selection",
    "records",
    "rows",
    "items",
    "data",
    "list",
    "collection",
];

/// Aggregate ontology-trait binding counts for one widget.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TraitCoverage {
    /// Number of required ontology traits across referenced types and actions.
    pub(crate) required_traits: usize,
    /// Number of required ontology traits satisfied by a matching `UiSemanticAnchor`.
    pub(crate) bound_traits: usize,
}

impl CheckCtx<'_> {
    /// Enforce reverse trait coverage on every ontology type and action referenced
    /// by this widget, returning trait counts for telemetry.
    pub(super) fn check_reverse_trait_coverage(&mut self) -> TraitCoverage {
        let referenced = collect_referenced_objects(self.ux, self.ontology);
        let mut coverage = TraitCoverage::default();
        let mut findings = Vec::new();
        for (object_name, pointer) in &referenced {
            self.check_object_reverse_traits(object_name, pointer, &mut coverage, &mut findings);
        }
        self.check_action_binding_reverse_traits(&mut coverage, &mut findings);
        for (pointer, message) in findings {
            self.push(codes::UNBOUND_TRAIT, &pointer, message);
        }
        coverage
    }

    fn check_object_reverse_traits(
        &self,
        object_name: &str,
        pointer: &str,
        coverage: &mut TraitCoverage,
        findings: &mut Vec<(String, String)>,
    ) {
        let mut missing = Vec::new();
        if self
            .ontology
            .implements_or_extends(object_name, APPROVAL_ANCESTORS)
        {
            coverage.required_traits = coverage.required_traits.saturating_add(1);
            if self.has_approval_anchor(object_name) {
                coverage.bound_traits = coverage.bound_traits.saturating_add(1);
            } else {
                missing.push("ApprovalGate".to_owned());
            }
        }
        let measure_props = self
            .ontology
            .object_measure_properties(object_name, &self.owner.scope);
        if !measure_props.is_empty() {
            for prop in &measure_props {
                coverage.required_traits = coverage.required_traits.saturating_add(1);
                if self.has_measure_anchor(object_name, Some(prop)) {
                    coverage.bound_traits = coverage.bound_traits.saturating_add(1);
                } else {
                    missing.push(format!("MeasureDisplay({prop})"));
                }
            }
        } else if self
            .ontology
            .is_measure_object(object_name, &self.owner.scope)
        {
            coverage.required_traits = coverage.required_traits.saturating_add(1);
            if self.has_measure_anchor(object_name, None) {
                coverage.bound_traits = coverage.bound_traits.saturating_add(1);
            } else {
                missing.push("MeasureDisplay".to_owned());
            }
        }
        if self
            .ontology
            .is_interval_object(object_name, &self.owner.scope)
        {
            coverage.required_traits = coverage.required_traits.saturating_add(1);
            if self.has_interval_anchor(object_name) {
                coverage.bound_traits = coverage.bound_traits.saturating_add(1);
            } else {
                missing.push("IntervalView".to_owned());
            }
        }
        if self
            .ontology
            .implements_or_extends(object_name, PROVENANCE_ANCESTORS)
        {
            coverage.required_traits = coverage.required_traits.saturating_add(1);
            if self.has_provenance_anchor(object_name) {
                coverage.bound_traits = coverage.bound_traits.saturating_add(1);
            } else {
                missing.push("ProvenanceTrigger".to_owned());
            }
        }
        for (prop_id, _) in self
            .ontology
            .consumption
            .effective_lifecycles(object_name, &self.owner.scope)
        {
            coverage.required_traits = coverage.required_traits.saturating_add(1);
            if self.has_lifecycle_anchor(object_name, prop_id.as_str()) {
                coverage.bound_traits = coverage.bound_traits.saturating_add(1);
            } else {
                missing.push(format!("LifecycleBadge({})", prop_id.as_str()));
            }
        }
        let consumption = self
            .ontology
            .consumption
            .effective_object_consumption(object_name);
        if consumption >= ConsumptionMode::Affine {
            coverage.required_traits = coverage.required_traits.saturating_add(1);
            if self.has_action_trigger_for_object(object_name) {
                coverage.bound_traits = coverage.bound_traits.saturating_add(1);
            } else {
                missing.push(format!("ActionTrigger({})", consumption.as_str()));
            }
        }
        if !missing.is_empty() {
            findings.push((
                pointer.to_owned(),
                format!(
                    "widget references ontology type {object_name:?} without required UiSemanticAnchor(s): {}",
                    missing.join(", ")
                ),
            ));
        }
    }

    fn check_action_binding_reverse_traits(
        &self,
        coverage: &mut TraitCoverage,
        findings: &mut Vec<(String, String)>,
    ) {
        for (index, binding) in self.ux.action_bindings.iter().enumerate() {
            let Some(root) = self
                .ontology
                .resolve_action_by_ref(&binding.action.id, &binding.action.version)
            else {
                continue;
            };
            let Some(target) = self.ontology.action_root_target_object(root) else {
                continue;
            };
            let consumption = self
                .ontology
                .consumption
                .effective_object_consumption(&target);
            if consumption >= ConsumptionMode::Affine {
                let action_id_unique = self
                    .ux
                    .action_bindings
                    .iter()
                    .filter(|other| other.action.id == binding.action.id)
                    .count()
                    == 1;
                let covered = self.ux.semantic_anchors.iter().any(|anchor| {
                    matches!(
                        anchor,
                        UiSemanticAnchor::ActionTrigger { action_id, .. }
                            if action_id == &binding.binding_id
                                || (action_id_unique && action_id == &binding.action.id)
                    )
                });
                if !covered {
                    coverage.required_traits = coverage.required_traits.saturating_add(1);
                    findings.push((
                        format!("/payload/ux/actionBindings/{index}"),
                        format!(
                            "widget binds action {:?} targeting {:?} object type {target:?} without a matching ActionTrigger UiSemanticAnchor",
                            binding.binding_id,
                            consumption.as_str()
                        ),
                    ));
                }
            }
        }
    }

    /// Detect unsealed raw payload/property access and client-side collection
    /// aggregation across widget expressions and custom catalog props.
    pub(super) fn check_raw_value_escapes(&mut self) {
        let referenced = collect_referenced_objects(self.ux, self.ontology);
        let mut anchored_props: BTreeSet<String> = BTreeSet::new();
        for object_name in referenced.keys() {
            for prop in self
                .ontology
                .object_measure_properties(object_name, &self.owner.scope)
            {
                if !self.has_sealed_measure_anchor(object_name, &prop) {
                    anchored_props.insert(prop);
                }
            }
        }
        let catalog_by_id: BTreeMap<&str, &WidgetCatalogEntry> = self
            .ux
            .catalog
            .iter()
            .map(|entry| (entry.entry_id.as_str(), entry))
            .collect();
        let mut findings = Vec::new();

        for (page_idx, page) in self.ux.pages.iter().enumerate() {
            let base = format!("/payload/ux/pages/{page_idx}");
            scan_node_escapes(
                &page.root,
                &format!("{base}/root"),
                &catalog_by_id,
                &anchored_props,
                &mut findings,
            );
            if let Some(machine) = &page.machine {
                for (tr_idx, tr) in machine.transitions.iter().enumerate() {
                    if let Some(guard) = &tr.guard {
                        scan_program_escape(
                            guard,
                            &format!("{base}/machine/transitions/{tr_idx}/guard"),
                            &mut findings,
                        );
                    }
                    for (field, expr) in &tr.assign {
                        scan_program_escape(
                            expr,
                            &format!("{base}/machine/transitions/{tr_idx}/assign/{field}"),
                            &mut findings,
                        );
                    }
                }
            }
        }

        for (idx, binding) in self.ux.action_bindings.iter().enumerate() {
            for (input_name, expr) in &binding.input_mapping {
                scan_program_escape(
                    expr,
                    &format!("/payload/ux/actionBindings/{idx}/inputMapping/{input_name}"),
                    &mut findings,
                );
            }
        }

        for (idx, placement) in self.ux.action_placements.iter().enumerate() {
            if let Some(cond) = &placement.enabled_when {
                scan_program_escape(
                    &cond.expression,
                    &format!("/payload/ux/actionPlacements/{idx}/enabledWhen/expression"),
                    &mut findings,
                );
            }
        }

        for (idx, ov) in self.ux.overrides.iter().enumerate() {
            if let WidgetOverrideValue::Visibility { condition } = &ov.value {
                scan_program_escape(
                    &condition.expression,
                    &format!("/payload/ux/overrides/{idx}/value/condition/expression"),
                    &mut findings,
                );
            }
        }

        for (pointer, message) in findings {
            self.push(codes::RAW_VALUE_ESCAPE, &pointer, message);
        }
    }

    fn matches_object(&self, anchor_obj: &str, target: &str) -> bool {
        let resolved = self.ontology.resolve_object_name(anchor_obj);
        resolved == target || self.ontology.is_subtype_of(target, &resolved)
    }

    fn has_approval_anchor(&self, target: &str) -> bool {
        self.ux.semantic_anchors.iter().any(|anchor| {
            matches!(
                anchor,
                UiSemanticAnchor::ApprovalGate { object_type, .. }
                    if self.matches_object(object_type, target)
            )
        })
    }

    fn has_measure_anchor(&self, target: &str, property_id: Option<&str>) -> bool {
        self.ux.semantic_anchors.iter().any(|anchor| {
            matches!(
                anchor,
                UiSemanticAnchor::MeasureDisplay {
                    object_type,
                    property,
                    ..
                } if self.matches_object(object_type, target)
                    && property_id.is_none_or(|expected| property == expected)
            )
        })
    }

    fn has_sealed_measure_anchor(&self, target: &str, property_id: &str) -> bool {
        self.ux.semantic_anchors.iter().any(|anchor| {
            matches!(
                anchor,
                UiSemanticAnchor::MeasureDisplay {
                    object_type,
                    property,
                    binds_unit_or_currency: true,
                    ..
                } if self.matches_object(object_type, target) && property == property_id
            )
        })
    }

    fn has_interval_anchor(&self, target: &str) -> bool {
        self.ux.semantic_anchors.iter().any(|anchor| {
            matches!(
                anchor,
                UiSemanticAnchor::IntervalView { object_type, .. }
                    if self.matches_object(object_type, target)
            )
        })
    }

    fn has_provenance_anchor(&self, target: &str) -> bool {
        self.ux.semantic_anchors.iter().any(|anchor| {
            matches!(
                anchor,
                UiSemanticAnchor::ProvenanceTrigger { object_type, .. }
                    if self.matches_object(object_type, target)
            )
        })
    }

    fn has_lifecycle_anchor(&self, target: &str, property_id: &str) -> bool {
        self.ux.semantic_anchors.iter().any(|anchor| {
            matches!(
                anchor,
                UiSemanticAnchor::LifecycleBadge {
                    object_type,
                    lifecycle_property,
                    ..
                } if self.matches_object(object_type, target) && lifecycle_property == property_id
            )
        })
    }

    fn has_action_trigger_for_object(&self, target: &str) -> bool {
        let direct = self.ux.semantic_anchors.iter().any(|anchor| {
            let UiSemanticAnchor::ActionTrigger {
                action_id,
                object_type,
                ..
            } = anchor
            else {
                return false;
            };
            if let Some(decl) = object_type.as_deref()
                && self.matches_object(decl, target)
            {
                return true;
            }
            self.ontology
                .resolve_action(self.owner, self.ux, action_id)
                .and_then(|root| self.ontology.action_root_target_object(root))
                .is_some_and(|resolved| self.matches_object(&resolved, target))
        });
        if direct {
            return true;
        }
        let target_lineage: BTreeSet<String> = self
            .ontology
            .consumption
            .object_lineage_names(target)
            .into_iter()
            .collect();
        super::linear::has_navigated_peer_action_trigger(
            self.owner,
            self.ux,
            self.ontology,
            &target_lineage,
        )
    }
}

pub(super) fn collect_referenced_objects(
    ux: &WidgetUx,
    ontology: &OntologyPool,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut record = |raw: &str, pointer: String| {
        let resolved = ontology.resolve_object_name(raw);
        if ontology.consumption.object(&resolved).is_some()
            || ontology.consumption.interface(&resolved).is_some()
        {
            out.entry(resolved).or_insert(pointer);
        }
    };

    for (idx, binding) in ux.data_bindings.iter().enumerate() {
        record(
            &binding.object.id,
            format!("/payload/ux/dataBindings/{idx}"),
        );
    }
    for (idx, page) in ux.pages.iter().enumerate() {
        if let Some(view) = &page.view {
            match &view.subject {
                WidgetViewSubject::ObjectType { object } => {
                    record(&object.id, format!("/payload/ux/pages/{idx}/view/subject"));
                }
                WidgetViewSubject::Action { action } => {
                    if let Some(root) = ontology.resolve_action_by_ref(&action.id, &action.version)
                        && let Some(target) = ontology.action_root_target_object(root)
                    {
                        record(&target, format!("/payload/ux/pages/{idx}/view/subject"));
                    }
                }
                WidgetViewSubject::Question { .. }
                | WidgetViewSubject::Transform { .. }
                | WidgetViewSubject::Dashboard { .. }
                | WidgetViewSubject::Flow { .. }
                | WidgetViewSubject::Decisions => {}
            }
        }
        if let Some(machine) = &page.machine
            && let Some(lifecycle) = &machine.lifecycle
        {
            record(
                &lifecycle.object_type,
                format!("/payload/ux/pages/{idx}/machine/lifecycle"),
            );
        }
    }
    for (idx, binding) in ux.action_bindings.iter().enumerate() {
        if let Some(root) =
            ontology.resolve_action_by_ref(&binding.action.id, &binding.action.version)
            && let Some(target) = ontology.action_root_target_object(root)
        {
            record(&target, format!("/payload/ux/actionBindings/{idx}"));
        }
    }
    for (idx, anchor) in ux.semantic_anchors.iter().enumerate() {
        let raw = match anchor {
            UiSemanticAnchor::MeasureDisplay { object_type, .. }
            | UiSemanticAnchor::IntervalView { object_type, .. }
            | UiSemanticAnchor::ApprovalGate { object_type, .. }
            | UiSemanticAnchor::LifecycleBadge { object_type, .. }
            | UiSemanticAnchor::ProvenanceTrigger { object_type, .. } => Some(object_type.as_str()),
            UiSemanticAnchor::ActionTrigger { object_type, .. } => object_type.as_deref(),
        };
        if let Some(name) = raw {
            record(name, format!("/payload/ux/semanticAnchors/{idx}"));
        }
    }
    out
}

fn scan_node_escapes(
    node: &WidgetNode,
    pointer: &str,
    catalog_by_id: &BTreeMap<&str, &WidgetCatalogEntry>,
    unsealed_measure_props: &BTreeSet<String>,
    out: &mut Vec<(String, String)>,
) {
    if let WidgetComponent::Catalog { entry, props, .. } = &node.component {
        let is_custom_or_opaque =
            catalog_by_id
                .get(entry.entry_id.as_str())
                .is_some_and(|declared| {
                    matches!(
                        declared.trust,
                        WidgetTrust::ContractChecked | WidgetTrust::OpaqueIsland
                    )
                });
        for (prop_name, expr) in props {
            let prop_ptr = format!("{pointer}/component/props/{prop_name}");
            scan_program_escape(expr, &prop_ptr, out);
            if is_custom_or_opaque && !unsealed_measure_props.is_empty() {
                for field in unsealed_measure_props {
                    if program_accesses_member(expr, field) {
                        out.push((
                            prop_ptr.clone(),
                            format!(
                                "custom catalog component {:?} reads unsealed domain measure/money property {field:?} in prop {prop_name:?} without a sealed MeasureDisplay UiSemanticAnchor",
                                entry.entry_id
                            ),
                        ));
                    }
                }
            }
        }
    }
    for (idx, child) in node.children.iter().enumerate() {
        scan_node_escapes(
            child,
            &format!("{pointer}/children/{idx}"),
            catalog_by_id,
            unsealed_measure_props,
            out,
        );
    }
}

fn scan_program_escape(program: &CoreProgram, pointer: &str, out: &mut Vec<(String, String)>) {
    if has_raw_payload_access(program) {
        out.push((
            pointer.to_owned(),
            "expression accesses unsealed raw payload data instead of a typed semantic anchor or projection"
                .to_owned(),
        ));
    }
    if client_side_aggregation(program) {
        out.push((
            pointer.to_owned(),
            "expression performs client-side aggregation `fold(...)` over a domain collection instead of binding a declarative View/Transform/Question projection"
                .to_owned(),
        ));
    }
}

fn has_raw_payload_access(program: &CoreProgram) -> bool {
    let mut found = false;
    crate::ui_core::each_binding(program, &mut |binding| {
        if found {
            return;
        }
        if let Op::Read { path } | Op::Exists { path } = &binding.op {
            let raw_token = RAW_PAYLOAD_TOKENS.contains(&path.alias.as_str())
                || RAW_PAYLOAD_TOKENS.contains(&path.property.as_str())
                || path
                    .hops
                    .iter()
                    .any(|hop| RAW_PAYLOAD_TOKENS.contains(&hop.as_str()));
            let input_payload = path.alias == "input"
                && (path.property.as_str() == "payload"
                    || path
                        .hops
                        .first()
                        .is_some_and(|hop| hop.as_str() == "payload"));
            if raw_token || input_payload {
                found = true;
            }
        } else if let Op::Field { field, .. } = &binding.op
            && RAW_PAYLOAD_TOKENS.contains(&field.as_str())
        {
            found = true;
        }
    });
    found
}

fn program_accesses_member(program: &CoreProgram, member: &str) -> bool {
    let mut found = false;
    crate::ui_core::each_binding(program, &mut |binding| {
        if found {
            return;
        }
        if let Op::Read { path } | Op::Exists { path } = &binding.op {
            if path.property.as_str() == member
                || path.hops.iter().any(|hop| hop.as_str() == member)
            {
                found = true;
            }
        } else if let Op::Field { field, .. } = &binding.op
            && field == member
        {
            found = true;
        }
    });
    found
}

fn client_side_aggregation(program: &CoreProgram) -> bool {
    let mut collections: BTreeSet<ValueId> = BTreeSet::new();
    let mut aggregated = false;
    crate::ui_core::each_binding(program, &mut |binding| {
        if let Op::Read { path } = &binding.op {
            let is_collection = COLLECTION_TOKENS.contains(&path.property.as_str())
                || path
                    .hops
                    .iter()
                    .any(|hop| COLLECTION_TOKENS.contains(&hop.as_str()));
            if is_collection {
                collections.insert(binding.id);
            }
        } else if let Op::Field { field, .. } = &binding.op {
            if COLLECTION_TOKENS.contains(&field.as_str()) {
                collections.insert(binding.id);
            }
        } else if let Op::Unwrap { value } = &binding.op {
            if collections.contains(value) {
                collections.insert(binding.id);
            }
        } else if let Op::Take { list, .. } = &binding.op {
            if collections.contains(list) {
                collections.insert(binding.id);
            }
        } else if let Op::ListConcat { lhs, rhs } = &binding.op {
            if collections.contains(lhs) || collections.contains(rhs) {
                collections.insert(binding.id);
            }
        } else if let Op::Fold { list, .. } = &binding.op
            && collections.contains(list)
        {
            aggregated = true;
        }
    });
    aggregated
}
