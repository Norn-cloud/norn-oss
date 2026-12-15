//! Baseline widget page composition, semantic ID import, and bounded overrides.

use std::collections::BTreeSet;

use norn_checker::Diagnostic;
use norn_checker::entity_scopes::{ScopedView, scope_visible};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, WidgetComponent, WidgetFieldTarget,
    WidgetNode, WidgetOverrideValue, WidgetUx,
};

use super::{
    ActionSurface, MAX_COMPOSITION_EXPANSIONS, MAX_WIDGET_NODE_DEPTH, Usage, UxChecker,
    dependency_matches, exceeds_widget_node_depth,
};

fn set_has(set: &BTreeSet<String>, value: &str) -> bool {
    set.contains(value)
}

fn set_has_opt(set: &BTreeSet<Option<String>>, value: Option<&str>) -> bool {
    set.contains(&value.map(str::to_owned))
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_overrides(&mut self) {
        let mut ops = BTreeSet::new();
        for (i, ov) in self.ux.overrides.iter().enumerate() {
            let path = format!("/payload/ux/overrides/{i}");
            let op = match &ov.value {
                WidgetOverrideValue::Label { .. } => "label",
                WidgetOverrideValue::Order { .. } => "order",
                WidgetOverrideValue::Grouping { .. } => "grouping",
                WidgetOverrideValue::Visibility { .. } => "visibility",
                WidgetOverrideValue::Control { .. } => "control",
                WidgetOverrideValue::ActionPlacement { .. } => "action_placement",
            };
            if !ops.insert((ov.target_semantic_id.as_str(), op)) {
                self.error(
                    &format!("{path}/value"),
                    "a target semantic id may receive each override operation at most once",
                );
            }
            if !set_has(&self.composed_semantic_ids, &ov.target_semantic_id) {
                self.error(
                    &format!("{path}/targetSemanticId"),
                    "overrides must target a semantic id from a composed baseline page",
                );
            }
            let Some(target) = self.semantic_nodes.get(&ov.target_semantic_id).cloned() else {
                self.error(
                    &format!("{path}/targetSemanticId"),
                    "override target does not exist in the composed component tree",
                );
                continue;
            };
            match &ov.value {
                WidgetOverrideValue::Label { value } if value.is_blank() => {
                    self.error(
                        &format!("{path}/value"),
                        "label override must contain nonblank localized text",
                    );
                }
                WidgetOverrideValue::Grouping { value } if value.trim().is_empty() => {
                    self.error(
                        &format!("{path}/value"),
                        "grouping override must not be blank",
                    );
                }
                WidgetOverrideValue::Visibility { condition } => {
                    self.check_condition(condition, &format!("{path}/value/condition"));
                }
                WidgetOverrideValue::Control { control } => {
                    self.check_display_initialization(
                        *control,
                        target.form_input_initialization,
                        &format!("{path}/value/control"),
                    );
                    let (Some(vt), super::SemanticTargetKind::Control) =
                        (target.value_type, target.target_kind)
                    else {
                        self.error(
                            &format!("{path}/value/control"),
                            "control override target must be a field semantic id",
                        );
                        continue;
                    };
                    self.check_control_type_with_option_type(
                        *control,
                        None,
                        target.option_key_type.as_ref(),
                        &vt,
                        &path,
                    );
                }
                WidgetOverrideValue::ActionPlacement { placement_id } => {
                    if target.target_kind != super::SemanticTargetKind::Action {
                        self.error(
                            &format!("{path}/value/placementId"),
                            "action placement override target must be an action semantic id",
                        );
                    }
                    if !self.placements.contains_key(placement_id.as_str()) {
                        self.error(
                            &format!("{path}/value/placementId"),
                            "action placement override names an unknown placement",
                        );
                    }
                }
                WidgetOverrideValue::Label { .. }
                | WidgetOverrideValue::Order { .. }
                | WidgetOverrideValue::Grouping { .. } => {}
            }
        }
    }

    fn decode_composed_ux(&self, artifact: &ArtifactEnvelope, path: &str) -> Option<WidgetUx> {
        let ArtifactPayload::Widget(payload) = &artifact.payload else {
            return None;
        };
        let Some(raw) = payload.ux.as_value() else {
            self.error(path, "composed widget has no typed UX contract");
            return None;
        };
        let Ok(ux) = serde_json::to_value(raw).and_then(serde_json::from_value::<WidgetUx>) else {
            self.error(path, "composed widget root cannot be decoded");
            return None;
        };
        if exceeds_widget_node_depth(&ux).is_some() {
            self.error(
                path,
                format!(
                    "composed widget component tree exceeds maximum nesting depth of {MAX_WIDGET_NODE_DEPTH}"
                ),
            );
            return None;
        }
        Some(ux)
    }

    pub(super) fn check_composition(
        &mut self,
        widget: &norn_ir::widget_ux::ArtifactRef,
        page_id: &str,
        host_page_id: &str,
        path: &str,
    ) {
        let Some(artifact) = self.resolve_ref(
            &widget.id,
            &widget.version,
            &ArtifactKind::Widget,
            &format!("{path}/widget"),
        ) else {
            return;
        };
        let identity = (
            widget.id.clone(),
            widget.version.clone(),
            page_id.to_owned(),
        );
        if self.composition_stack.contains(&identity) {
            self.error(path, "widget composition contains a recursive page cycle");
            return;
        }
        if self.composition_expansions >= MAX_COMPOSITION_EXPANSIONS {
            self.error(
                path,
                format!(
                    "widget composition exceeds maximum expansion limit of {MAX_COMPOSITION_EXPANSIONS}"
                ),
            );
            return;
        }
        self.composition_expansions = self.composition_expansions.saturating_add(1);
        let Some(ux) = self.decode_composed_ux(artifact, path) else {
            return;
        };
        let Some(selected_page) = ux.pages.iter().find(|p| p.page_id == page_id) else {
            self.error(
                &format!("{path}/pageId"),
                "composed widget page does not exist",
            );
            return;
        };
        if selected_page.context_params.iter().any(|p| p.required) {
            self.error(
                &format!("{path}/pageId"),
                "composition cannot supply required context parameters to its baseline page",
            );
        }
        let mut selected_ids = BTreeSet::new();
        let mut selected_stack = BTreeSet::new();
        let mut sem_expansions = 0_usize;
        collect_composed_page_semantic_ids(
            self.all,
            artifact,
            &ux,
            page_id,
            &mut selected_stack,
            &mut sem_expansions,
            &mut selected_ids,
        );
        let composed = self.composed;
        let Some(view) = composed.get(artifact) else {
            self.error(
                path,
                "composed widget's scope has no view of the artifact set",
            );
            return;
        };
        let mut nested_findings = page_findings(artifact, &ux, page_id, view);
        let mut nested = UxChecker::new(
            artifact,
            self.all,
            view.catalog(),
            self.registry,
            composed,
            &ux,
            &mut nested_findings,
        );
        nested.enforce_effect_root = false;
        nested.composition_stack.clone_from(&self.composition_stack);
        nested.composition_stack.insert(identity);
        nested.composition_expansions = self.composition_expansions;
        nested.check();
        let laws = nested.law_findings();
        self.composition_expansions = nested.composition_expansions;
        self.import_rendered_lists(&nested, page_id, host_page_id, path);
        self.import_composed_semantics(&nested, &selected_ids, host_page_id, path);
        drop(nested);
        nested_findings.extend(laws);
        if !nested_findings.is_empty() {
            self.error(
                path,
                "composed widget page or one of its referenced pages fails typed UX validation",
            );
        }
    }

    fn import_composed_semantics(
        &mut self,
        source: &UxChecker<'_, '_, '_, '_>,
        selected_ids: &BTreeSet<String>,
        host_page_id: &str,
        path: &str,
    ) {
        for (sid, target) in source
            .semantic_nodes
            .iter()
            .filter(|(id, _)| set_has(selected_ids, id))
        {
            if set_has(&self.local_semantic_ids, sid)
                || set_has(&self.local_field_ids, sid)
                || self.semantic_nodes.contains_key(sid)
            {
                self.error(
                    path,
                    format!("composed semantic id {sid:?} collides with another component id"),
                );
                continue;
            }
            self.composed_semantic_ids.insert(sid.clone());
            if set_has(&source.form_owned_semantics, sid) {
                self.form_owned_semantics.insert(sid.clone());
            }
            self.page_uses
                .entry(Usage::Semantic(sid.clone()))
                .or_default()
                .insert(Some(host_page_id.to_owned()));
            if let Some(surface) = source.action_surfaces.get(sid) {
                self.action_surfaces.insert(sid.clone(), surface.clone());
            }
            if let Some(surfaces) = source.usage_surfaces.get(&Usage::Semantic(sid.clone())) {
                for surface in surfaces {
                    let mapped = match surface {
                        ActionSurface::List(id) | ActionSurface::Detail(id)
                            if source.bindings.get(id.as_str()).copied()
                                != self.bindings.get(id.as_str()).copied() =>
                        {
                            ActionSurface::Page
                        }
                        ActionSurface::Form(id)
                            if source.forms.get(id.as_str()).copied()
                                != self.forms.get(id.as_str()).copied() =>
                        {
                            ActionSurface::Page
                        }
                        ActionSurface::Page
                        | ActionSurface::List(_)
                        | ActionSurface::Detail(_)
                        | ActionSurface::Form(_) => surface.clone(),
                    };
                    self.add_surface_use(Usage::Semantic(sid.clone()), &mapped);
                }
            }
            self.semantic_nodes.insert(sid.clone(), target.clone());
        }
    }

    fn import_rendered_lists(
        &mut self,
        source: &UxChecker<'_, '_, '_, '_>,
        page_id: &str,
        host_page_id: &str,
        path: &str,
    ) {
        let key = Some(page_id.to_owned());
        for (id, pages) in &source.rendered_lists {
            if !set_has_opt(pages, key.as_deref()) {
                continue;
            }
            let Some(binding) = source.bindings.get(id.as_str()).copied() else {
                continue;
            };
            if self.bindings.get(id.as_str()).copied() != Some(binding) {
                continue;
            }
            let Some(selection) = source.list_selections.get(id).copied() else {
                continue;
            };
            if self
                .list_selections
                .get(id)
                .is_some_and(|m| *m != selection)
            {
                self.error(
                    path,
                    "composed list cannot use a conflicting host selection mode",
                );
                continue;
            }
            self.list_selections.insert(id.clone(), selection);
            self.list_row_contexts.insert(id.clone());
            self.rendered_lists
                .entry(id.clone())
                .or_default()
                .insert(Some(host_page_id.to_owned()));
        }
    }
}

fn collect_composed_page_semantic_ids(
    all: &[&ArtifactEnvelope],
    artifact: &ArtifactEnvelope,
    ux: &WidgetUx,
    page_id: &str,
    stack: &mut BTreeSet<(String, String, String)>,
    expansions: &mut usize,
    out: &mut BTreeSet<String>,
) {
    if *expansions >= MAX_COMPOSITION_EXPANSIONS {
        return;
    }
    let id = (
        artifact.artifact_id.clone(),
        artifact.version.clone(),
        page_id.to_owned(),
    );
    if !stack.insert(id.clone()) {
        return;
    }
    *expansions = expansions.saturating_add(1);
    if let Some(page) = ux.pages.iter().find(|p| p.page_id == page_id) {
        collect_tree_semantic_ids(all, artifact, ux, &page.root, stack, expansions, out);
    }
    stack.remove(&id);
}

fn collect_tree_semantic_ids(
    all: &[&ArtifactEnvelope],
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    node: &WidgetNode,
    stack: &mut BTreeSet<(String, String, String)>,
    expansions: &mut usize,
    out: &mut BTreeSet<String>,
) {
    if let Some(id) = &node.semantic_id {
        out.insert(id.clone());
    }
    match &node.component {
        WidgetComponent::Section { section } => {
            collect_prop_field_ids(ux, &section.fields, out);
        }
        WidgetComponent::List { fields, .. } => {
            collect_prop_field_ids(ux, fields, out);
        }
        WidgetComponent::ChildGrid { field_ids, .. } => out.extend(field_ids.iter().cloned()),
        WidgetComponent::Field { field_id } => {
            out.insert(field_id.clone());
        }
        WidgetComponent::Composition { widget, page_id } => {
            let pinned = owner
                .dependencies
                .iter()
                .any(|d| dependency_matches(d, &widget.id, &widget.version, &ArtifactKind::Widget));
            if pinned
                && let Some(composed) = all.iter().rev().find(|c| {
                    c.kind() == ArtifactKind::Widget
                        && c.artifact_id == widget.id
                        && c.version == widget.version
                        && scope_visible(&owner.scope, &c.scope)
                })
                && let Some(composed_ux) = super::composed_ux(owner, all, widget)
            {
                collect_composed_page_semantic_ids(
                    all,
                    composed,
                    &composed_ux,
                    page_id,
                    stack,
                    expansions,
                    out,
                );
            }
        }
        WidgetComponent::Form { .. }
        | WidgetComponent::Action { .. }
        | WidgetComponent::Navigation { .. }
        | WidgetComponent::Control { .. }
        | WidgetComponent::Catalog { .. }
        | WidgetComponent::Detail { .. }
        | WidgetComponent::Dialog { .. } => {}
    }
    for child in &node.children {
        collect_tree_semantic_ids(all, owner, ux, child, stack, expansions, out);
    }
}

fn collect_prop_field_ids(
    ux: &WidgetUx,
    props: &[norn_ir::PropertyRef],
    out: &mut BTreeSet<String>,
) {
    for prop in props {
        for field in &ux.fields {
            if matches!(&field.target, WidgetFieldTarget::Property { property: t } if t == prop) {
                out.insert(field.field_id.clone());
            }
        }
    }
}

fn page_findings(
    widget: &ArtifactEnvelope,
    ux: &WidgetUx,
    page_id: &str,
    view: &ScopedView<'_>,
) -> Vec<Diagnostic> {
    let Some(index) = ux.pages.iter().position(|p| p.page_id == page_id) else {
        return Vec::new();
    };
    let names_lifecycle = ux
        .pages
        .get(index)
        .is_some_and(|p| p.machine.as_ref().is_some_and(|m| m.lifecycle.is_some()));
    let lifecycle = if names_lifecycle {
        crate::ui_lifecycle::check(widget, ux, view.pool(), view.installed_model())
    } else {
        Vec::new()
    };
    let composed =
        |other: &norn_ir::WidgetArtifactRef| super::composed_ux(widget, view.pool(), other);
    let prefix = format!("/payload/ux/pages/{index}/");
    lifecycle
        .into_iter()
        .chain(crate::ui_catalog::check(widget, ux, &composed))
        .filter(|f| {
            f.span
                .as_ref()
                .is_some_and(|s| s.pointer.starts_with(&prefix))
        })
        .chain(crate::ui_catalog::placed_entry_findings(
            widget, ux, index, &composed,
        ))
        .collect()
}
