//! Per-binding and cross-widget route-graph linear discharge verification
//! (`widget.ontology.linear_orphan`), backed by `norn-datalog` reachability.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_checker::consumption::reachable_states;
use norn_datalog::{Budget, ExecBudget, Facts, Value, evaluate};
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ConsumptionMode, Lifecycle,
    UiSemanticAnchor, WidgetComponent, WidgetNavigationDestination, WidgetNode, WidgetUx,
    WidgetViewSubject,
};

use super::pool::{IndexedWidget, OntologyPool};
use super::{CheckCtx, codes};

const DISCHARGE_RULES: &str = "
can_discharge(S) :- terminal(S).
can_discharge(S) :- discharge_edge(S, T), can_discharge(T).
";

struct LinearTarget {
    binding_id: Option<String>,
    object_name: String,
    pointer: String,
}

impl<'a> CheckCtx<'a> {
    fn displayed_linear_targets(&self) -> Vec<LinearTarget> {
        let (mut targets, mut covered, mut seen) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
        let is_lin = |nm: &str| {
            self.ontology.consumption.effective_object_consumption(nm) == ConsumptionMode::Linear
        };
        for (ix, bnd) in self.ux.data_bindings.iter().enumerate() {
            let name = self.ontology.resolve_object_name(&bnd.object.id);
            if is_lin(&name) {
                covered.insert(name.clone());
                targets.push(LinearTarget {
                    binding_id: Some(bnd.binding_id.clone()),
                    object_name: name,
                    pointer: format!("/payload/ux/dataBindings/{ix}"),
                });
            }
        }
        for (ix, anchor) in self.ux.semantic_anchors.iter().enumerate() {
            let Some(raw) = anchor_object_type(anchor) else {
                continue;
            };
            let name = self.ontology.resolve_object_name(raw);
            if !BTreeSet::contains(&covered, &name) && is_lin(&name) && seen.insert(name.clone()) {
                targets.push(LinearTarget {
                    binding_id: None,
                    object_name: name,
                    pointer: format!("/payload/ux/semanticAnchors/{ix}"),
                });
            }
        }
        targets
    }

    pub(super) fn check_linear_orphans(&mut self) {
        let targets = self.displayed_linear_targets();
        if targets.is_empty() {
            return;
        }
        let bnd_targets = action_binding_targets(self.ux);
        let lineages: Vec<BTreeSet<String>> = targets
            .iter()
            .map(|tg| {
                self.ontology
                    .consumption
                    .object_lineage_names(&tg.object_name)
                    .into_iter()
                    .collect()
            })
            .collect();
        let mut pending = Vec::new();
        for (target, lineage) in targets.iter().zip(&lineages) {
            let lifecycles = self
                .ontology
                .consumption
                .effective_lifecycles(&target.object_name, &self.owner.scope);
            let mut triggers =
                self.local_triggers(target, lineage, &targets, &lineages, &bnd_targets);
            visit_peer_anchors(
                self.owner,
                self.ux,
                self.ontology,
                target.binding_id.as_deref(),
                lineage,
                |peer, anc| {
                    if let Some(root) = matching_trigger_root(peer, self.ontology, anc, lineage) {
                        triggers.push(root);
                    }
                },
            );
            for (prop_id, lc) in &lifecycles {
                let terms: BTreeSet<&str> = lc.terminal.iter().map(String::as_str).collect();
                let mut discharged = BTreeSet::new();
                for root in &triggers {
                    if let Some(ActionEffectProgram::FireTransition {
                        object_kind,
                        lifecycle: fp,
                        transition,
                        ..
                    }) = &root.effect_program
                        && BTreeSet::contains(
                            lineage,
                            &self.ontology.resolve_object_name(object_kind),
                        )
                        && fp == prop_id
                    {
                        discharged.insert(transition.as_str().to_owned());
                    }
                }
                let ok_states = datalog_dischargeable(lc, &terms, &discharged);
                let stranded: Vec<&str> = reachable_states(lc)
                    .into_iter()
                    .filter(|st| {
                        !BTreeSet::contains(&terms, *st) && !BTreeSet::contains(&ok_states, *st)
                    })
                    .collect();
                if !stranded.is_empty() {
                    let msg = format!(
                        "linear {:?} lifecycle {:?} lacks discharge path from: {}",
                        target.object_name,
                        prop_id.as_str(),
                        stranded.join(", ")
                    );
                    pending.push((target.pointer.clone(), msg));
                }
            }
        }
        for (ptr, msg) in pending {
            self.push(codes::LINEAR_ORPHAN, &ptr, msg);
        }
    }

    fn local_triggers(
        &self,
        target: &LinearTarget,
        lineage: &BTreeSet<String>,
        all_targets: &[LinearTarget],
        all_lineages: &[BTreeSet<String>],
        binding_targets: &BTreeMap<&str, BTreeSet<String>>,
    ) -> Vec<&'a ActionRoot> {
        self.ux
            .semantic_anchors
            .iter()
            .filter_map(|anchor| {
                let UiSemanticAnchor::ActionTrigger {
                    action_id,
                    object_type,
                    ..
                } = anchor
                else {
                    return None;
                };
                let root = self
                    .ontology
                    .resolve_action(self.owner, self.ux, action_id)?;
                let act_target = self.ontology.action_root_target_object(root)?;
                if !BTreeSet::contains(lineage, &act_target) {
                    return None;
                }
                if let Some(raw) = object_type.as_deref() {
                    let decl = self.ontology.resolve_object_name(raw);
                    if !self.ontology.is_subtype_of(&decl, &act_target)
                        || !BTreeSet::contains(lineage, &decl)
                    {
                        return None;
                    }
                }
                if let Some(bid) = target.binding_id.as_deref() {
                    let attached = find_action_binding(self.ux, action_id)
                        .and_then(|ab| binding_targets.get(ab.binding_id.as_str()))
                        .filter(|set| !set.is_empty());
                    if let Some(ids) = attached {
                        if !BTreeSet::contains(ids, bid) {
                            return None;
                        }
                    } else if count_matching_targets(all_targets, all_lineages, &act_target) > 1 {
                        return None;
                    }
                }
                Some(root)
            })
            .collect()
    }
}

fn anchor_object_type(anchor: &UiSemanticAnchor) -> Option<&str> {
    match anchor {
        UiSemanticAnchor::MeasureDisplay { object_type, .. }
        | UiSemanticAnchor::IntervalView { object_type, .. }
        | UiSemanticAnchor::ApprovalGate { object_type, .. }
        | UiSemanticAnchor::LifecycleBadge { object_type, .. }
        | UiSemanticAnchor::ProvenanceTrigger { object_type, .. } => Some(object_type.as_str()),
        UiSemanticAnchor::ActionTrigger { .. } => None,
    }
}

fn find_action_binding<'a>(
    ux: &'a WidgetUx,
    action_id: &str,
) -> Option<&'a norn_ir::WidgetUxActionBinding> {
    ux.action_bindings
        .iter()
        .find(|bn| bn.binding_id == action_id)
        .or_else(|| {
            let mut iter = ux
                .action_bindings
                .iter()
                .filter(|bn| bn.action.id == action_id);
            let first = iter.next()?;
            iter.next().is_none().then_some(first)
        })
}

fn count_matching_targets(
    targets: &[LinearTarget],
    lineages: &[BTreeSet<String>],
    target: &str,
) -> usize {
    targets
        .iter()
        .zip(lineages)
        .filter(|(tg, ln)| tg.binding_id.is_some() && BTreeSet::contains(ln, target))
        .count()
}

fn matching_trigger_root<'a>(
    peer: &IndexedWidget,
    ontology: &'a OntologyPool,
    anchor: &UiSemanticAnchor,
    lineage: &BTreeSet<String>,
) -> Option<&'a ActionRoot> {
    let UiSemanticAnchor::ActionTrigger {
        action_id,
        object_type,
        ..
    } = anchor
    else {
        return None;
    };
    let root = ontology.resolve_action(&peer.envelope, &peer.ux, action_id)?;
    let act_target = ontology.action_root_target_object(root)?;
    let ok = BTreeSet::contains(lineage, &act_target)
        && object_type.as_deref().is_none_or(|raw| {
            let decl = ontology.resolve_object_name(raw);
            ontology.is_subtype_of(&decl, &act_target) && BTreeSet::contains(lineage, &decl)
        });
    ok.then_some(root)
}

fn datalog_dischargeable(
    lifecycle: &Lifecycle,
    terminals: &BTreeSet<&str>,
    discharged: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut input: Facts = BTreeMap::new();
    let term_rows = input.entry("terminal".to_owned()).or_default();
    for &tm in terminals {
        term_rows.push(vec![Value::Text(tm.to_owned())]);
    }
    let edge_rows = input.entry("discharge_edge".to_owned()).or_default();
    for tr in &lifecycle.transitions {
        if BTreeSet::contains(discharged, tr.id.as_str()) {
            for src in &tr.from {
                edge_rows.push(vec![Value::Text(src.clone()), Value::Text(tr.to.clone())]);
            }
        }
    }
    let fallback = || terminals.iter().map(|st| (*st).to_owned()).collect();
    let Some(program) = crate::ui_laws::compile_program(DISCHARGE_RULES) else {
        return fallback();
    };
    let Ok(eval) = evaluate(&program, &input, Budget::default(), ExecBudget::default()) else {
        return fallback();
    };
    eval.tuples("can_discharge")
        .iter()
        .filter_map(|row| match row.as_slice() {
            [Value::Text(st)] => Some(st.clone()),
            _ => None,
        })
        .collect()
}

pub(super) fn has_navigated_peer_action_trigger(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
    lineage: &BTreeSet<String>,
) -> bool {
    let mut covered = false;
    visit_peer_anchors(owner, ux, ontology, None, lineage, |peer, anchor| {
        if covered {
            return;
        }
        if matching_trigger_root(peer, ontology, anchor, lineage).is_some() {
            covered = true;
            return;
        }
        if let UiSemanticAnchor::ActionTrigger {
            action_id,
            object_type: Some(raw),
            ..
        } = anchor
            && let Some(root) = ontology.resolve_action(&peer.envelope, &peer.ux, action_id)
            && ontology.action_root_target_object(root).is_none()
            && BTreeSet::contains(lineage, &ontology.resolve_object_name(raw))
        {
            covered = true;
        }
    });
    covered
}

fn find_page<'a>(ux: &'a WidgetUx, page_id: &str) -> Option<&'a norn_ir::WidgetPage> {
    ux.pages.iter().find(|pg| pg.page_id == page_id)
}

fn visit_peer_anchors<'a>(
    owner: &'a ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &'a OntologyPool,
    binding_id: Option<&str>,
    lineage: &BTreeSet<String>,
    mut visit: impl FnMut(&'a IndexedWidget, &'a UiSemanticAnchor),
) {
    if ontology.widgets.is_empty() {
        return;
    }
    let mut visited = BTreeSet::from([(
        owner.artifact_id.as_str(),
        owner.version.as_str(),
        None::<&'a str>,
    )]);
    let mut queue = VecDeque::new();
    enqueue_nav(
        None,
        ux,
        None,
        ontology,
        lineage,
        binding_id,
        &mut visited,
        &mut queue,
    );
    while let Some((peer, selected)) = queue.pop_front() {
        if let Some(pid) = selected {
            if let Some(page) = find_page(&peer.ux, pid) {
                let (node_ids, action_ids) = page_trigger_handles(&peer.ux, page);
                for anchor in &peer.ux.semantic_anchors {
                    if let UiSemanticAnchor::ActionTrigger {
                        slot, action_id, ..
                    } = anchor
                        && (BTreeSet::contains(&node_ids, slot.as_str())
                            || BTreeSet::contains(&action_ids, action_id.as_str()))
                    {
                        visit(peer, anchor);
                    }
                }
            }
        } else {
            for anchor in &peer.ux.semantic_anchors {
                visit(peer, anchor);
            }
        }
        enqueue_nav(
            Some(peer),
            &peer.ux,
            selected,
            ontology,
            lineage,
            None,
            &mut visited,
            &mut queue,
        );
    }
}

fn page_trigger_handles<'a>(
    ux: &'a WidgetUx,
    page: &'a norn_ir::WidgetPage,
) -> (BTreeSet<&'a str>, BTreeSet<&'a str>) {
    let (mut nodes, mut placements, mut forms, mut actions) = (
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    );
    if let Some(vw) = &page.view
        && let WidgetViewSubject::Action { action } = &vw.subject
    {
        actions.insert(action.id.as_str());
    }
    let mut stack = vec![&page.root];
    while let Some(node) = stack.pop() {
        nodes.insert(node.node_id.as_str());
        if let Some(sem) = &node.semantic_id {
            nodes.insert(sem.as_str());
        }
        if let WidgetComponent::Action { placement_id } = &node.component {
            placements.insert(placement_id.as_str());
            actions.insert(placement_id.as_str());
        } else if let WidgetComponent::Form { form_id } = &node.component {
            forms.insert(form_id.as_str());
        }
        stack.extend(node.children.iter());
    }
    let mut bindings = BTreeSet::new();
    for pl in &ux.action_placements {
        if BTreeSet::contains(&placements, pl.placement_id.as_str()) {
            bindings.insert(pl.binding_id.as_str());
            actions.insert(pl.binding_id.as_str());
        }
    }
    for fm in &ux.forms {
        if BTreeSet::contains(&forms, fm.form_id.as_str()) {
            bindings.insert(fm.submit_binding_id.as_str());
            actions.insert(fm.submit_binding_id.as_str());
        }
    }
    for bnd in &ux.action_bindings {
        if BTreeSet::contains(&bindings, bnd.binding_id.as_str()) {
            actions.insert(bnd.action.id.as_str());
        }
    }
    (nodes, actions)
}

#[expect(clippy::too_many_arguments, reason = "BFS queue enqueue helper")]
fn enqueue_nav<'a>(
    current: Option<&'a IndexedWidget>,
    ux: &WidgetUx,
    selected: Option<&str>,
    ontology: &'a OntologyPool,
    lineage: &BTreeSet<String>,
    req_binding: Option<&str>,
    visited: &mut BTreeSet<(&'a str, &'a str, Option<&'a str>)>,
    queue: &mut VecDeque<(&'a IndexedWidget, Option<&'a str>)>,
) {
    let mut placed_nav: Option<BTreeSet<&str>> = selected.map(|_| BTreeSet::new());
    for page in ux
        .pages
        .iter()
        .filter(|pg| selected.is_none_or(|tg| pg.page_id == tg))
    {
        let mut stack = vec![&page.root];
        while let Some(node) = stack.pop() {
            if let WidgetComponent::Composition { widget, page_id } = &node.component {
                for peer in &ontology.widgets {
                    if peer.envelope.artifact_id == widget.id
                        && peer.envelope.version == widget.version
                        && let Some(target) = find_page(&peer.ux, page_id)
                        && visited.insert((
                            peer.envelope.artifact_id.as_str(),
                            peer.envelope.version.as_str(),
                            Some(target.page_id.as_str()),
                        ))
                    {
                        queue.push_back((peer, Some(target.page_id.as_str())));
                    }
                }
            } else if let WidgetComponent::Navigation { item_id } = &node.component
                && let Some(ids) = placed_nav.as_mut()
            {
                ids.insert(item_id.as_str());
            }
            stack.extend(node.children.iter());
        }
    }
    let mut has_obj = false;
    for item in &ux.navigation_items {
        if placed_nav
            .as_ref()
            .is_some_and(|ids| !BTreeSet::contains(ids, item.item_id.as_str()))
        {
            continue;
        }
        if let WidgetNavigationDestination::Object {
            object,
            data_binding_id,
        } = &item.destination
            && BTreeSet::contains(lineage, &ontology.resolve_object_name(&object.id))
            && req_binding.is_none_or(|bid| data_binding_id == bid)
        {
            has_obj = true;
        } else if let WidgetNavigationDestination::Page { page_id, .. } = &item.destination
            && let Some(peer) = current
            && selected.is_some()
            && let Some(target) = find_page(&peer.ux, page_id)
            && visited.insert((
                peer.envelope.artifact_id.as_str(),
                peer.envelope.version.as_str(),
                Some(target.page_id.as_str()),
            ))
        {
            queue.push_back((peer, Some(target.page_id.as_str())));
        }
    }
    if has_obj {
        for peer in &ontology.widgets {
            if handles_lineage(peer, ontology, lineage)
                && visited.insert((
                    peer.envelope.artifact_id.as_str(),
                    peer.envelope.version.as_str(),
                    None,
                ))
            {
                queue.push_back((peer, None));
            }
        }
    }
}

fn handles_lineage(
    peer: &IndexedWidget,
    ontology: &OntologyPool,
    lineage: &BTreeSet<String>,
) -> bool {
    let has = |raw: &str| BTreeSet::contains(lineage, &ontology.resolve_object_name(raw));
    peer.ux.data_bindings.iter().any(|bn| has(&bn.object.id))
        || peer.ux.pages.iter().any(|pg| matches!(pg.view.as_ref().map(|vw| &vw.subject), Some(WidgetViewSubject::ObjectType { object }) if has(&object.id)))
        || peer.ux.semantic_anchors.iter().any(|anc| match anc {
            UiSemanticAnchor::ActionTrigger { action_id, object_type, .. } => {
                object_type.as_deref().is_some_and(has)
                    || ontology.resolve_action(&peer.envelope, &peer.ux, action_id).and_then(|rt| ontology.action_root_target_object(rt)).is_some_and(|tg| BTreeSet::contains(lineage, &tg))
            }
            other @ (UiSemanticAnchor::MeasureDisplay { .. }
            | UiSemanticAnchor::IntervalView { .. }
            | UiSemanticAnchor::ApprovalGate { .. }
            | UiSemanticAnchor::LifecycleBadge { .. }
            | UiSemanticAnchor::ProvenanceTrigger { .. }) => anchor_object_type(other).is_some_and(has),
        })
}

#[expect(
    clippy::too_many_lines,
    reason = "single-pass binding target index across widget surfaces"
)]
fn action_binding_targets(ux: &WidgetUx) -> BTreeMap<&str, BTreeSet<String>> {
    let form_db: BTreeMap<&str, &str> = ux
        .forms
        .iter()
        .filter_map(|fm| Some((fm.form_id.as_str(), fm.data_binding_id.as_deref()?)))
        .collect();
    let (mut pl_dbs, mut grid_dbs): (BTreeMap<&str, BTreeSet<String>>, BTreeMap<&str, &str>) =
        (BTreeMap::new(), BTreeMap::new());
    for page in &ux.pages {
        let mut stack: Vec<(&WidgetNode, Option<&str>)> = vec![(&page.root, None)];
        while let Some((node, surface)) = stack.pop() {
            let next = if let WidgetComponent::Detail { data_binding_id }
            | WidgetComponent::List {
                data_binding_id, ..
            } = &node.component
            {
                Some(data_binding_id.as_str())
            } else if let WidgetComponent::Form { form_id } = &node.component {
                form_db.get(form_id.as_str()).copied()
            } else if let WidgetComponent::ChildGrid {
                data_binding_id, ..
            } = &node.component
            {
                if let Some(db) = data_binding_id.as_deref() {
                    grid_dbs.insert(node.node_id.as_str(), db);
                }
                surface
            } else if let WidgetComponent::Action { placement_id } = &node.component {
                if let Some(db) = surface {
                    pl_dbs
                        .entry(placement_id.as_str())
                        .or_default()
                        .insert(db.to_owned());
                }
                surface
            } else {
                surface
            };
            stack.extend(node.children.iter().map(|ch| (ch, next)));
        }
    }
    let mut by_bnd: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for fm in &ux.forms {
        if let Some(db) = &fm.data_binding_id {
            by_bnd
                .entry(fm.submit_binding_id.as_str())
                .or_default()
                .insert(db.clone());
        }
    }
    for pl in &ux.action_placements {
        let slot = by_bnd.entry(pl.binding_id.as_str()).or_default();
        slot.extend(pl.selection_binding_id.iter().cloned());
        slot.extend(
            pl.form_id
                .as_deref()
                .and_then(|fid| form_db.get(fid).copied())
                .map(str::to_owned),
        );
        if let Some(cond) = &pl.enabled_when {
            slot.extend(
                [
                    &cond.inputs.record_binding_id,
                    &cond.inputs.selection_binding_id,
                ]
                .into_iter()
                .flatten()
                .cloned(),
            );
        }
        if let Some(sdbs) = pl_dbs.get(pl.placement_id.as_str()) {
            slot.extend(sdbs.iter().cloned());
        }
    }
    ux.action_bindings
        .iter()
        .map(|ab| {
            let mut dbs = by_bnd.remove(ab.binding_id.as_str()).unwrap_or_default();
            dbs.extend(
                [
                    &ab.inputs.record_binding_id,
                    &ab.inputs.selection_binding_id,
                ]
                .into_iter()
                .flatten()
                .cloned(),
            );
            dbs.extend(
                ab.inputs
                    .draft_form_id
                    .as_deref()
                    .and_then(|fid| form_db.get(fid).copied())
                    .map(str::to_owned),
            );
            dbs.extend(
                ab.inputs
                    .row_grid_id
                    .as_deref()
                    .and_then(|gid| grid_dbs.get(gid).copied())
                    .map(str::to_owned),
            );
            (ab.binding_id.as_str(), dbs)
        })
        .collect()
}
