//! Reverse trait coverage (`widget.ontology.unbound_trait`) and raw value
//! escape detection (`widget.ontology.raw_value_escape`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ConsumptionMode, UiSemanticAnchor, WidgetCatalogEntry, WidgetComponent, WidgetNode,
    WidgetOverrideValue, WidgetTrust, WidgetUx, WidgetViewSubject,
};

use super::pool::OntologyPool;
use super::{APPROVAL_ANCESTORS, CheckCtx, PROVENANCE_ANCESTORS, codes};

const RAW_PAYLOAD_TOKENS: &[&str] = &["rawPayload", "raw_payload", "$raw"];
const CLIENT_AGG_FNS: &[&str] = &[
    "sum",
    "avg",
    "mean",
    "min",
    "max",
    "reduce",
    "fold",
    "groupBy",
    "aggregate",
];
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
                        scan_expr_escape(
                            guard.as_str(),
                            &format!("{base}/machine/transitions/{tr_idx}/guard"),
                            &mut findings,
                        );
                    }
                    for (field, expr) in &tr.assign {
                        scan_expr_escape(
                            expr.as_str(),
                            &format!("{base}/machine/transitions/{tr_idx}/assign/{field}"),
                            &mut findings,
                        );
                    }
                }
            }
        }

        for (idx, binding) in self.ux.action_bindings.iter().enumerate() {
            for (input_name, expr) in &binding.input_mapping {
                scan_expr_escape(
                    expr.as_str(),
                    &format!("/payload/ux/actionBindings/{idx}/inputMapping/{input_name}"),
                    &mut findings,
                );
            }
        }

        for (idx, placement) in self.ux.action_placements.iter().enumerate() {
            if let Some(cond) = &placement.enabled_when {
                scan_expr_escape(
                    cond.expression.as_str(),
                    &format!("/payload/ux/actionPlacements/{idx}/enabledWhen/expression"),
                    &mut findings,
                );
            }
        }

        for (idx, ov) in self.ux.overrides.iter().enumerate() {
            if let WidgetOverrideValue::Visibility { condition } = &ov.value {
                scan_expr_escape(
                    condition.expression.as_str(),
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
        self.ux.navigation_items.iter().any(|nav| {
            let norn_ir::WidgetNavigationDestination::Object { object, .. } = &nav.destination
            else {
                return false;
            };
            let nav_target = self.ontology.resolve_object_name(&object.id);
            if !target_lineage.contains(&nav_target) {
                return false;
            }
            self.ontology.widgets.iter().any(|peer| {
                peer.envelope.artifact_id != self.owner.artifact_id
                    && peer.ux.semantic_anchors.iter().any(|anchor| {
                        let UiSemanticAnchor::ActionTrigger {
                            action_id,
                            object_type,
                            ..
                        } = anchor
                        else {
                            return false;
                        };
                        object_type
                            .as_deref()
                            .is_some_and(|ot| self.matches_object(ot, target))
                            || self
                                .ontology
                                .resolve_action(&peer.envelope, &peer.ux, action_id)
                                .and_then(|root| self.ontology.action_root_target_object(root))
                                .is_some_and(|ot| self.matches_object(&ot, target))
                    })
            })
        })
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
            scan_expr_escape(expr.as_str(), &prop_ptr, out);
            if is_custom_or_opaque && !unsealed_measure_props.is_empty() {
                let stripped = strip_string_literals(expr.as_str());
                for field in unsealed_measure_props {
                    if accesses_member(&stripped, field) {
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

fn scan_expr_escape(expr: &str, pointer: &str, out: &mut Vec<(String, String)>) {
    let stripped = strip_string_literals(expr);
    if has_raw_payload_access(&stripped) {
        out.push((
            pointer.to_owned(),
            format!(
                "expression {expr:?} accesses unsealed raw payload data instead of a typed semantic anchor or projection"
            ),
        ));
    }
    if let Some(agg_fn) = client_side_aggregation(&stripped) {
        out.push((
            pointer.to_owned(),
            format!(
                "expression {expr:?} performs client-side aggregation `{agg_fn}(...)` over a domain collection instead of binding a declarative View/Transform/Question projection"
            ),
        ));
    }
}

fn strip_string_literals(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in src.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            out.push(' ');
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn has_raw_payload_access(stripped: &str) -> bool {
    if RAW_PAYLOAD_TOKENS
        .iter()
        .any(|tok| contains_ident(stripped, tok))
    {
        return true;
    }
    accesses_receiver_member(stripped, "input", "payload")
}

fn client_side_aggregation(stripped: &str) -> Option<&'static str> {
    let has_collection = COLLECTION_TOKENS
        .iter()
        .any(|tok| contains_ident(stripped, tok));
    if !has_collection {
        return None;
    }
    CLIENT_AGG_FNS
        .iter()
        .copied()
        .find(|func| calls_function(stripped, func))
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn contains_ident(src: &str, ident: &str) -> bool {
    let bytes = src.as_bytes();
    let len = ident.len();
    for (idx, _) in src.match_indices(ident) {
        let left_ok = idx == 0
            || !bytes
                .get(idx.saturating_sub(1))
                .copied()
                .is_some_and(is_ident_byte);
        let right_ok = !bytes
            .get(idx.saturating_add(len))
            .copied()
            .is_some_and(is_ident_byte);
        if left_ok && right_ok {
            return true;
        }
    }
    false
}

fn accesses_receiver_member(src: &str, receiver: &str, member: &str) -> bool {
    let bytes = src.as_bytes();
    let recv_len = receiver.len();
    let mem_len = member.len();
    for (idx, _) in src.match_indices(receiver) {
        let left_ok = idx == 0
            || !bytes
                .get(idx.saturating_sub(1))
                .copied()
                .is_some_and(|b| is_ident_byte(b) || b == b'.');
        if !left_ok {
            continue;
        }
        let after_recv = src
            .get(idx.saturating_add(recv_len)..)
            .unwrap_or("")
            .trim_start();
        let after_dot = after_recv
            .strip_prefix("?.")
            .or_else(|| after_recv.strip_prefix('.'));
        let Some(after_dot) = after_dot else {
            continue;
        };
        let rest = after_dot.trim_start();
        if let Some(tail) = rest.strip_prefix(member) {
            let right_ok = !tail.as_bytes().first().copied().is_some_and(is_ident_byte);
            if right_ok && mem_len > 0 {
                return true;
            }
        }
    }
    false
}

fn accesses_member(src: &str, member: &str) -> bool {
    let needle = format!(".{member}");
    let bytes = src.as_bytes();
    let len = needle.len();
    for (idx, _) in src.match_indices(&needle) {
        let right_ok = !bytes
            .get(idx.saturating_add(len))
            .copied()
            .is_some_and(is_ident_byte);
        if right_ok {
            return true;
        }
    }
    false
}

fn calls_function(src: &str, func: &str) -> bool {
    let bytes = src.as_bytes();
    let len = func.len();
    for (idx, _) in src.match_indices(func) {
        let left_ok = idx == 0
            || !bytes
                .get(idx.saturating_sub(1))
                .copied()
                .is_some_and(is_ident_byte);
        if !left_ok {
            continue;
        }
        let rest = src.get(idx.saturating_add(len)..).unwrap_or("");
        if rest.trim_start().starts_with('(') {
            return true;
        }
    }
    false
}
