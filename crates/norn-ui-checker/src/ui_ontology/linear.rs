//! Per-binding and cross-widget route-graph linear discharge verification
//! (`widget.ontology.linear_orphan`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_checker::consumption::reachable_states;
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ConsumptionMode, Lifecycle,
    UiSemanticAnchor, WidgetComponent, WidgetNavigationDestination, WidgetNode, WidgetUx,
    WidgetUxActionBinding, WidgetViewSubject,
};

use super::pool::{IndexedWidget, OntologyPool};
use super::{CheckCtx, codes};

struct LinearDisplayTarget {
    binding_id: Option<String>,
    object_name: String,
    pointer: String,
}

impl<'a> CheckCtx<'a> {
    fn displayed_linear_targets(&self) -> Vec<LinearDisplayTarget> {
        let mut targets = Vec::new();
        let mut covered_by_binding = BTreeSet::new();
        let is_linear = |name: &str| {
            self.ontology.consumption.effective_object_consumption(name) == ConsumptionMode::Linear
        };
        for (index, binding) in self.ux.data_bindings.iter().enumerate() {
            let name = self.ontology.resolve_object_name(&binding.object.id);
            if is_linear(&name) {
                covered_by_binding.insert(name.clone());
                targets.push(LinearDisplayTarget {
                    binding_id: Some(binding.binding_id.clone()),
                    object_name: name,
                    pointer: format!("/payload/ux/dataBindings/{index}"),
                });
            }
        }
        let mut seen_anchor_types = BTreeSet::new();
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
                if !covered_by_binding.contains(&name)
                    && is_linear(&name)
                    && seen_anchor_types.insert(name.clone())
                {
                    targets.push(LinearDisplayTarget {
                        binding_id: None,
                        object_name: name,
                        pointer: format!("/payload/ux/semanticAnchors/{index}"),
                    });
                }
            }
        }
        targets
    }

    pub(super) fn check_linear_orphans(&mut self) {
        let targets = self.displayed_linear_targets();
        if targets.is_empty() {
            return;
        }
        let binding_targets = action_binding_targets(self.ux);
        let target_lineages: Vec<BTreeSet<String>> = targets
            .iter()
            .map(|t| {
                self.ontology
                    .consumption
                    .object_lineage_names(&t.object_name)
                    .into_iter()
                    .collect()
            })
            .collect();
        let mut pending_findings = Vec::new();
        for (target, lineage) in targets.iter().zip(&target_lineages) {
            let lifecycles = self
                .ontology
                .consumption
                .effective_lifecycles(&target.object_name, &self.owner.scope);
            let mut triggers = self.triggers_for_target(
                target,
                lineage,
                &targets,
                &target_lineages,
                &binding_targets,
            );
            triggers.extend(navigated_peer_triggers(
                self.owner,
                self.ux,
                self.ontology,
                target.binding_id.as_deref(),
                lineage,
            ));
            for (prop_id, lifecycle) in &lifecycles {
                let terminals: BTreeSet<&str> =
                    lifecycle.terminal.iter().map(String::as_str).collect();
                let mut discharged_transitions = BTreeSet::new();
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
                    let subject = target.binding_id.as_deref().map_or_else(
                        || format!("linear object type {:?}", target.object_name),
                        |bid| {
                            format!(
                                "linear binding {bid:?} (object type {:?})",
                                target.object_name
                            )
                        },
                    );
                    pending_findings.push((
                        target.pointer.clone(),
                        format!(
                            "widget displays {subject} lifecycle {:?} with reachable non-terminal states lacking a widget discharge path to a terminal state: {}",
                            prop_id.as_str(),
                            stranded.join(", "),
                        ),
                    ));
                }
            }
        }
        for (pointer, message) in pending_findings {
            self.push(codes::LINEAR_ORPHAN, &pointer, message);
        }
    }

    fn triggers_for_target(
        &self,
        target: &LinearDisplayTarget,
        lineage: &BTreeSet<String>,
        all_targets: &[LinearDisplayTarget],
        all_lineages: &[BTreeSet<String>],
        binding_targets: &BTreeMap<&str, BTreeSet<String>>,
    ) -> Vec<&'a ActionRoot> {
        self.ux
            .semantic_anchors
            .iter()
            .filter_map(|anchor| match anchor {
                UiSemanticAnchor::ActionTrigger {
                    action_id,
                    object_type,
                    ..
                } => {
                    let root = self
                        .ontology
                        .resolve_action(self.owner, self.ux, action_id)?;
                    let action_target = self.ontology.action_root_target_object(root)?;
                    if !lineage.contains(&action_target) {
                        return None;
                    }
                    if let Some(raw_decl) = object_type.as_deref() {
                        let decl = self.ontology.resolve_object_name(raw_decl);
                        if !self.ontology.is_subtype_of(&decl, &action_target)
                            || !lineage.contains(&decl)
                        {
                            return None;
                        }
                    }
                    if let Some(binding_id) = target.binding_id.as_deref() {
                        let attached = action_binding_for_trigger(self.ux, action_id)
                            .and_then(|ab| binding_targets.get(ab.binding_id.as_str()))
                            .filter(|set| !set.is_empty());
                        if let Some(attached_ids) = attached {
                            if !attached_ids.contains(binding_id) {
                                return None;
                            }
                        } else {
                            let matching_bindings = all_targets
                                .iter()
                                .zip(all_lineages)
                                .filter(|(cand, cand_lin)| {
                                    cand.binding_id.is_some() && cand_lin.contains(&action_target)
                                })
                                .count();
                            if matching_bindings > 1 {
                                return None;
                            }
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
}

pub(super) fn navigated_peer_triggers<'a>(
    owner: &'a ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &'a OntologyPool,
    binding_id: Option<&str>,
    lineage: &BTreeSet<String>,
) -> Vec<&'a ActionRoot> {
    if ontology.widgets.is_empty() {
        return Vec::new();
    }
    let mut visited: BTreeSet<(&str, &str)> = BTreeSet::new();
    visited.insert((owner.artifact_id.as_str(), owner.version.as_str()));
    let mut queue: VecDeque<&'a IndexedWidget> = VecDeque::new();
    enqueue_nav_targets(
        ux,
        ontology,
        lineage,
        binding_id,
        &mut visited,
        &mut queue,
    );
    let mut triggers = Vec::new();
    while let Some(peer) = queue.pop_front() {
        for anchor in &peer.ux.semantic_anchors {
            if let UiSemanticAnchor::ActionTrigger {
                action_id,
                object_type,
                ..
            } = anchor
                && let Some(root) = ontology.resolve_action(&peer.envelope, &peer.ux, action_id)
                && let Some(action_target) = ontology.action_root_target_object(root)
                && lineage.contains(&action_target)
            {
                let decl_ok = object_type.as_deref().is_none_or(|raw_decl| {
                    let decl = ontology.resolve_object_name(raw_decl);
                    ontology.is_subtype_of(&decl, &action_target) && lineage.contains(&decl)
                });
                if decl_ok {
                    triggers.push(root);
                }
            }
        }
        enqueue_nav_targets(&peer.ux, ontology, lineage, None, &mut visited, &mut queue);
    }
    triggers
}

fn enqueue_nav_targets<'a>(
    ux: &WidgetUx,
    ontology: &'a OntologyPool,
    lineage: &BTreeSet<String>,
    required_binding_id: Option<&str>,
    visited: &mut BTreeSet<(&'a str, &'a str)>,
    queue: &mut VecDeque<&'a IndexedWidget>,
) {
    let has_object_nav = ux
        .navigation_items
        .iter()
        .any(|item| match &item.destination {
            WidgetNavigationDestination::Object {
                object,
                data_binding_id,
            } => {
                let nav_obj = ontology.resolve_object_name(&object.id);
                lineage.contains(&nav_obj)
                    && required_binding_id.is_none_or(|bid| data_binding_id == bid)
            }
            WidgetNavigationDestination::Page { .. }
            | WidgetNavigationDestination::NativeProjection { .. } => false,
        });
    if has_object_nav {
        for peer in &ontology.widgets {
            let key = (
                peer.envelope.artifact_id.as_str(),
                peer.envelope.version.as_str(),
            );
            if widget_handles_lineage(peer, ontology, lineage) && visited.insert(key) {
                queue.push_back(peer);
            }
        }
    }
    for page in &ux.pages {
        let mut stack = vec![&page.root];
        while let Some(node) = stack.pop() {
            if let WidgetComponent::Composition { widget, .. } = &node.component {
                for peer in &ontology.widgets {
                    if peer.envelope.artifact_id == widget.id
                        && peer.envelope.version == widget.version
                        && visited.insert((
                            peer.envelope.artifact_id.as_str(),
                            peer.envelope.version.as_str(),
                        ))
                    {
                        queue.push_back(peer);
                    }
                }
            }
            for child in &node.children {
                stack.push(child);
            }
        }
    }
}

fn widget_handles_lineage(
    peer: &IndexedWidget,
    ontology: &OntologyPool,
    lineage: &BTreeSet<String>,
) -> bool {
    if peer
        .ux
        .data_bindings
        .iter()
        .any(|b| lineage.contains(&ontology.resolve_object_name(&b.object.id)))
    {
        return true;
    }
    if peer.ux.pages.iter().any(|p| {
        matches!(
            p.view.as_ref().map(|v| &v.subject),
            Some(WidgetViewSubject::ObjectType { object })
                if lineage.contains(&ontology.resolve_object_name(&object.id))
        )
    }) {
        return true;
    }
    peer.ux.semantic_anchors.iter().any(|anchor| match anchor {
        UiSemanticAnchor::ActionTrigger {
            action_id,
            object_type,
            ..
        } => {
            object_type
                .as_deref()
                .is_some_and(|raw| lineage.contains(&ontology.resolve_object_name(raw)))
                || ontology
                    .resolve_action(&peer.envelope, &peer.ux, action_id)
                    .and_then(|root| ontology.action_root_target_object(root))
                    .is_some_and(|t| lineage.contains(&t))
        }
        UiSemanticAnchor::MeasureDisplay { object_type, .. }
        | UiSemanticAnchor::IntervalView { object_type, .. }
        | UiSemanticAnchor::ApprovalGate { object_type, .. }
        | UiSemanticAnchor::LifecycleBadge { object_type, .. }
        | UiSemanticAnchor::ProvenanceTrigger { object_type, .. } => {
            lineage.contains(&ontology.resolve_object_name(object_type))
        }
    })
}

fn collect_page_surfaces<'a>(
    ux: &'a WidgetUx,
    form_db: &BTreeMap<&'a str, &'a str>,
) -> (
    BTreeMap<&'a str, BTreeSet<String>>,
    BTreeMap<&'a str, &'a str>,
) {
    let mut placement_dbs: BTreeMap<&'a str, BTreeSet<String>> = BTreeMap::new();
    let mut grid_dbs: BTreeMap<&'a str, &'a str> = BTreeMap::new();
    for page in &ux.pages {
        let mut stack: Vec<(&'a WidgetNode, Option<&'a str>)> = vec![(&page.root, None)];
        while let Some((node, surface)) = stack.pop() {
            let next_surface = match &node.component {
                WidgetComponent::Detail { data_binding_id }
                | WidgetComponent::List {
                    data_binding_id, ..
                } => Some(data_binding_id.as_str()),
                WidgetComponent::Form { form_id } => form_db.get(form_id.as_str()).copied(),
                WidgetComponent::ChildGrid {
                    data_binding_id, ..
                } => {
                    if let Some(db) = data_binding_id.as_deref() {
                        grid_dbs.insert(node.node_id.as_str(), db);
                    }
                    surface
                }
                WidgetComponent::Action { placement_id } => {
                    if let Some(db) = surface {
                        placement_dbs
                            .entry(placement_id.as_str())
                            .or_default()
                            .insert(db.to_owned());
                    }
                    surface
                }
                WidgetComponent::Section { .. }
                | WidgetComponent::Dialog { .. }
                | WidgetComponent::Field { .. }
                | WidgetComponent::Navigation { .. }
                | WidgetComponent::Catalog { .. }
                | WidgetComponent::Control { .. }
                | WidgetComponent::Composition { .. } => surface,
            };
            for child in &node.children {
                stack.push((child, next_surface));
            }
        }
    }
    (placement_dbs, grid_dbs)
}

fn action_binding_targets(ux: &WidgetUx) -> BTreeMap<&str, BTreeSet<String>> {
    let form_db: BTreeMap<&str, &str> = ux
        .forms
        .iter()
        .filter_map(|f| Some((f.form_id.as_str(), f.data_binding_id.as_deref()?)))
        .collect();
    let (placement_dbs, grid_dbs) = collect_page_surfaces(ux, &form_db);
    ux.action_bindings
        .iter()
        .map(|ab| {
            let mut dbs = BTreeSet::new();
            for id in [
                &ab.inputs.record_binding_id,
                &ab.inputs.selection_binding_id,
            ]
            .into_iter()
            .flatten()
            {
                dbs.insert(id.clone());
            }
            if let Some(db) = ab
                .inputs
                .draft_form_id
                .as_deref()
                .and_then(|fid| form_db.get(fid).copied())
            {
                dbs.insert(db.to_owned());
            }
            if let Some(db) = ab
                .inputs
                .row_grid_id
                .as_deref()
                .and_then(|gid| grid_dbs.get(gid).copied())
            {
                dbs.insert(db.to_owned());
            }
            for form in ux
                .forms
                .iter()
                .filter(|f| f.submit_binding_id == ab.binding_id)
            {
                if let Some(db) = &form.data_binding_id {
                    dbs.insert(db.clone());
                }
            }
            for pl in ux
                .action_placements
                .iter()
                .filter(|p| p.binding_id == ab.binding_id)
            {
                if let Some(db) = &pl.selection_binding_id {
                    dbs.insert(db.clone());
                }
                if let Some(db) = pl
                    .form_id
                    .as_deref()
                    .and_then(|fid| form_db.get(fid).copied())
                {
                    dbs.insert(db.to_owned());
                }
                if let Some(cond) = &pl.enabled_when {
                    for id in [
                        &cond.inputs.record_binding_id,
                        &cond.inputs.selection_binding_id,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        dbs.insert(id.clone());
                    }
                }
                if let Some(surface_dbs) = placement_dbs.get(pl.placement_id.as_str()) {
                    dbs.extend(surface_dbs.iter().cloned());
                }
            }
            (ab.binding_id.as_str(), dbs)
        })
        .collect()
}

fn action_binding_for_trigger<'a>(
    ux: &'a WidgetUx,
    action_id: &str,
) -> Option<&'a WidgetUxActionBinding> {
    ux.action_bindings
        .iter()
        .find(|b| b.binding_id == action_id)
        .or_else(|| {
            let mut matches = ux
                .action_bindings
                .iter()
                .filter(|b| b.action.id == action_id);
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        })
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
