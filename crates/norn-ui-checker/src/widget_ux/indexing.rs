//! Stable ID uniqueness, render-use indexing, and Datalog page-use propagation.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use norn_ir::{
    ArtifactKind, WidgetComponent, WidgetDataBinding, WidgetDataQuery, WidgetExpressionInputs,
    WidgetFieldTarget, WidgetFilterValue, WidgetNavigationDestination, WidgetNode,
    WidgetOverrideValue, WidgetValueType,
};

use crate::ui_ontology::datalog::{CompiledProgram, FactBag, eval, parse_program};

use super::{
    ActionSurface, FormInputInitialization, SemanticNode, SemanticTargetKind, SurfaceContext,
    Usage, UxChecker, path_index,
};

const PAGE_USE_RULES: &str = "
used_on(U, P) :- direct_use(U, P).
used_on(T, P) :- used_on(S, P), use_edge(S, T).
";

fn page_use_program() -> Option<&'static CompiledProgram> {
    static PROGRAM: OnceLock<Option<CompiledProgram>> = OnceLock::new();
    PROGRAM
        .get_or_init(|| parse_program(PAGE_USE_RULES))
        .as_ref()
}

fn encode_usage(u: &Usage) -> String {
    match u {
        Usage::Binding(id) => format!("b:{id}"),
        Usage::Action(id) => format!("a:{id}"),
        Usage::Field(id) => format!("f:{id}"),
        Usage::Form(id) => format!("m:{id}"),
        Usage::Placement(id) => format!("p:{id}"),
        Usage::Navigation(id) => format!("n:{id}"),
        Usage::Semantic(id) => format!("s:{id}"),
    }
}

fn decode_usage(s: &str) -> Option<Usage> {
    let (tag, id) = s.split_once(':')?;
    let id = id.to_owned();
    Some(match tag {
        "b" => Usage::Binding(id),
        "a" => Usage::Action(id),
        "f" => Usage::Field(id),
        "m" => Usage::Form(id),
        "p" => Usage::Placement(id),
        "n" => Usage::Navigation(id),
        "s" => Usage::Semantic(id),
        _ => return None,
    })
}

fn encode_page(p: Option<&str>) -> String {
    match p {
        Some(id) => format!("p:{id}"),
        None => String::new(),
    }
}

fn decode_page(s: &str) -> Option<String> {
    s.strip_prefix("p:").map(str::to_owned)
}

fn set_has_str(set: &BTreeSet<String>, value: &str) -> bool {
    set.contains(value)
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn index_render_uses(&mut self) {
        if let Some(app) = &self.ux.app {
            for id in &app.navigation_item_ids {
                self.page_uses
                    .entry(Usage::Navigation(id.clone()))
                    .or_default()
                    .insert(None);
            }
        }
        for (i, page) in self.ux.pages.iter().enumerate() {
            self.index_node_uses(
                &page.root,
                &page.page_id,
                &ActionSurface::Page,
                &format!("/payload/ux/pages/{i}/root"),
            );
        }
    }

    fn index_node_uses(
        &mut self,
        node: &WidgetNode,
        page_id: &str,
        surface: &ActionSurface,
        path: &str,
    ) {
        let form_owned = matches!(surface, ActionSurface::Form(_))
            || matches!(&node.component, WidgetComponent::Form { .. })
            || matches!(&node.component, WidgetComponent::Field { field_id }
            if self.ux.fields.iter().any(|f| f.field_id == *field_id && matches!(
                &f.target, WidgetFieldTarget::FormInput { .. } | WidgetFieldTarget::ParentProperty { .. }
            )));
        if let Some(id) = &node.semantic_id {
            self.add_page_use(Usage::Semantic(id.clone()), page_id);
            self.add_surface_use(Usage::Semantic(id.clone()), surface);
            if form_owned {
                self.form_owned_semantics.insert(id.clone());
            }
            if matches!(&node.component, WidgetComponent::Action { .. }) {
                self.action_surfaces
                    .insert(id.clone(), self.surface_context(surface));
            }
        }
        let child_surface = self.index_node_component(node, page_id, surface, form_owned, path);
        for (i, child) in node.children.iter().enumerate() {
            self.index_node_uses(
                child,
                page_id,
                &child_surface,
                &format!("{path}/children/{i}"),
            );
        }
    }

    fn index_node_component(
        &mut self,
        node: &WidgetNode,
        page_id: &str,
        surface: &ActionSurface,
        form_owned: bool,
        path: &str,
    ) -> ActionSurface {
        match &node.component {
            WidgetComponent::Section { section } => {
                for prop in &section.fields {
                    self.index_property_use(prop, page_id, surface);
                }
                surface.clone()
            }
            WidgetComponent::List {
                data_binding_id,
                fields,
                ..
            } => {
                self.add_page_use(Usage::Binding(data_binding_id.clone()), page_id);
                self.rendered_lists
                    .entry(data_binding_id.clone())
                    .or_default()
                    .insert(Some(page_id.to_owned()));
                let list_surf = ActionSurface::List(data_binding_id.clone());
                for prop in fields {
                    self.index_property_use(prop, page_id, &list_surf);
                }
                list_surf
            }
            WidgetComponent::Detail { data_binding_id } => {
                self.add_page_use(Usage::Binding(data_binding_id.clone()), page_id);
                ActionSurface::Detail(data_binding_id.clone())
            }
            WidgetComponent::ChildGrid {
                form_id,
                data_binding_id,
                field_ids,
                ..
            } => {
                if let Some(bid) = data_binding_id {
                    self.add_page_use(Usage::Binding(bid.clone()), page_id);
                    self.rendered_lists
                        .entry(bid.clone())
                        .or_default()
                        .insert(Some(page_id.to_owned()));
                }
                let tsurf = data_binding_id
                    .as_ref()
                    .map_or_else(|| surface.clone(), |id| ActionSurface::List(id.clone()));
                for fid in field_ids {
                    self.add_page_use(Usage::Field(fid.clone()), page_id);
                    self.add_page_use(Usage::Semantic(fid.clone()), page_id);
                    self.add_surface_use(Usage::Field(fid.clone()), &tsurf);
                    self.add_surface_use(Usage::Semantic(fid.clone()), &tsurf);
                    self.form_owned_semantics.insert(fid.clone());
                }
                ActionSurface::Form(form_id.clone())
            }
            WidgetComponent::Form { form_id } => {
                self.add_page_use(Usage::Form(form_id.clone()), page_id);
                self.rendered_forms
                    .entry(form_id.clone())
                    .or_default()
                    .insert(Some(page_id.to_owned()));
                ActionSurface::Form(form_id.clone())
            }
            WidgetComponent::Field { field_id } => {
                self.add_page_use(Usage::Field(field_id.clone()), page_id);
                self.add_page_use(Usage::Semantic(field_id.clone()), page_id);
                self.add_surface_use(Usage::Field(field_id.clone()), surface);
                self.add_surface_use(Usage::Semantic(field_id.clone()), surface);
                if form_owned {
                    self.form_owned_semantics.insert(field_id.clone());
                }
                surface.clone()
            }
            WidgetComponent::Action { placement_id } => {
                self.add_page_use(Usage::Placement(placement_id.clone()), page_id);
                self.add_surface_use(Usage::Placement(placement_id.clone()), surface);
                surface.clone()
            }
            WidgetComponent::Navigation { item_id } => {
                self.add_page_use(Usage::Navigation(item_id.clone()), page_id);
                self.add_surface_use(Usage::Navigation(item_id.clone()), surface);
                surface.clone()
            }
            WidgetComponent::Composition {
                widget,
                page_id: src,
            } => {
                self.check_composition(widget, src, page_id, &format!("{path}/component"));
                surface.clone()
            }
            WidgetComponent::Dialog { .. }
            | WidgetComponent::Control { .. }
            | WidgetComponent::Catalog { .. } => surface.clone(),
        }
    }

    fn surface_context(&self, surface: &ActionSurface) -> SurfaceContext {
        SurfaceContext {
            surface: surface.clone(),
            binding: match surface {
                ActionSurface::List(id) | ActionSurface::Detail(id) => {
                    self.bindings.get(id.as_str()).copied().cloned()
                }
                ActionSurface::Page | ActionSurface::Form(_) => None,
            },
            form: match surface {
                ActionSurface::Form(id) => self.forms.get(id.as_str()).copied().cloned(),
                ActionSurface::Page | ActionSurface::List(_) | ActionSurface::Detail(_) => None,
            },
            selection: match surface {
                ActionSurface::List(id) => self.list_selections.get(id).copied(),
                ActionSurface::Page | ActionSurface::Detail(_) | ActionSurface::Form(_) => None,
            },
        }
    }

    fn add_page_use(&mut self, usage: Usage, page_id: &str) {
        self.page_uses
            .entry(usage)
            .or_default()
            .insert(Some(page_id.to_owned()));
    }

    pub(super) fn add_surface_use(&mut self, usage: Usage, surface: &ActionSurface) {
        self.usage_surfaces
            .entry(usage)
            .or_default()
            .push(surface.clone());
    }

    fn index_property_use(
        &mut self,
        property: &norn_ir::PropertyRef,
        page_id: &str,
        surface: &ActionSurface,
    ) {
        self.add_page_use(Usage::Binding(property.binding_id.clone()), page_id);
        let ids: Vec<String> = self
            .ux
            .fields
            .iter()
            .filter(|f| matches!(&f.target, WidgetFieldTarget::Property { property: t } if t == property))
            .map(|f| f.field_id.clone())
            .collect();
        for id in ids {
            self.add_page_use(Usage::Field(id.clone()), page_id);
            self.add_page_use(Usage::Semantic(id.clone()), page_id);
            self.add_surface_use(Usage::Field(id.clone()), surface);
            self.add_surface_use(Usage::Semantic(id), surface);
        }
    }

    pub(super) fn index_override_uses(&mut self) {
        for (i, ov) in self.ux.overrides.iter().enumerate() {
            let WidgetOverrideValue::ActionPlacement { placement_id } = &ov.value else {
                continue;
            };
            if !set_has_str(&self.composed_semantic_ids, &ov.target_semantic_id) {
                continue;
            }
            let Some(surface) = self.action_surfaces.get(&ov.target_semantic_id).cloned() else {
                continue;
            };
            let Some(pl) = self.placements.get(placement_id.as_str()).copied() else {
                continue;
            };
            let path = format!("/payload/ux/overrides/{i}/value/placementId");
            if let Some(binding) = &surface.binding {
                if self.bindings.get(binding.binding_id.as_str()).copied() != Some(binding) {
                    self.error(
                        &path,
                        "action placement override must preserve the imported surface's data binding",
                    );
                } else if let Some(sel) = surface.selection
                    && self
                        .list_selections
                        .get(&binding.binding_id)
                        .is_some_and(|e| *e != sel)
                {
                    self.error(
                        &path,
                        "action placement override cannot change the imported list selection mode",
                    );
                }
            }
            if let Some(form) = &surface.form
                && self.forms.get(form.form_id.as_str()).copied() != Some(form)
            {
                self.error(
                    &path,
                    "action placement override must preserve the imported surface's form",
                );
            }
            self.check_action_surface(pl, &surface.surface, &path);
            self.add_surface_use(Usage::Placement(placement_id.clone()), &surface.surface);
            self.referenced_placements.insert(placement_id.clone());
            let pages = self
                .page_uses
                .get(&Usage::Semantic(ov.target_semantic_id.clone()))
                .cloned()
                .unwrap_or_default();
            self.page_uses
                .entry(Usage::Placement(placement_id.clone()))
                .or_default()
                .extend(pages);
        }
    }

    pub(super) fn propagate_page_uses(&mut self) {
        let mut facts = FactBag::default();
        for (usage, pages) in &self.page_uses {
            let u = encode_usage(usage);
            for p in pages {
                let ps = encode_page(p.as_deref());
                facts.add("direct_use", [u.as_str(), ps.as_str()]);
            }
        }
        emit_use_edges(self.ux, &mut facts);
        if let Some(program) = page_use_program()
            && let Ok(res) = eval(program, &facts)
        {
            for row in res.tuples("used_on") {
                if let [u, p] = row.as_slice()
                    && let Some(usage) = decode_usage(&res.text(u))
                {
                    self.page_uses
                        .entry(usage)
                        .or_default()
                        .insert(decode_page(&res.text(p)));
                }
            }
        }
    }

    pub(super) fn usage_at(&self, path: &str) -> Option<Usage> {
        let ux = self.ux;
        path_index(path, "/payload/ux/dataBindings/")
            .and_then(|i| ux.data_bindings.get(i))
            .map(|b| Usage::Binding(b.binding_id.clone()))
            .or_else(|| {
                path_index(path, "/payload/ux/actionBindings/")
                    .and_then(|i| ux.action_bindings.get(i))
                    .map(|b| Usage::Action(b.binding_id.clone()))
            })
            .or_else(|| {
                path_index(path, "/payload/ux/fields/")
                    .and_then(|i| ux.fields.get(i))
                    .map(|f| Usage::Field(f.field_id.clone()))
            })
            .or_else(|| {
                path_index(path, "/payload/ux/forms/")
                    .and_then(|i| ux.forms.get(i))
                    .map(|f| Usage::Form(f.form_id.clone()))
            })
            .or_else(|| {
                path_index(path, "/payload/ux/actionPlacements/")
                    .and_then(|i| ux.action_placements.get(i))
                    .map(|p| Usage::Placement(p.placement_id.clone()))
            })
            .or_else(|| {
                path_index(path, "/payload/ux/navigationItems/")
                    .and_then(|i| ux.navigation_items.get(i))
                    .map(|n| Usage::Navigation(n.item_id.clone()))
            })
            .or_else(|| {
                path_index(path, "/payload/ux/overrides/")
                    .and_then(|i| ux.overrides.get(i))
                    .map(|o| Usage::Semantic(o.target_semantic_id.clone()))
            })
    }

    pub(super) fn pages_at(&self, path: &str) -> BTreeSet<Option<String>> {
        self.usage_at(path)
            .and_then(|u| self.page_uses.get(&u))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn check_context_page_at(&self, page_id: &str, path: &str) -> bool {
        let pages = self.pages_at(path);
        let ok = !pages.is_empty() && pages.iter().all(|p| p.as_deref() == Some(page_id));
        if !ok {
            self.error(
                path,
                "contextPageId must match every rendering or invocation page; context is unavailable at this use",
            );
        }
        ok
    }

    pub(super) fn check_ids(&mut self) {
        let ux = self.ux;
        if let Some(app) = &ux.app {
            self.check_global_id(&mut BTreeSet::new(), &app.app_id, "/payload/ux/app/appId");
            self.check_unique_ids(
                app.routes.iter().map(|r| r.route_id.as_str()),
                "app/routes",
                "routeId",
            );
            for id in &app.navigation_item_ids {
                self.navigation_uses
                    .entry(id.clone())
                    .or_default()
                    .push(None);
            }
        }
        self.check_page_header_ids();
        self.check_unique_ids(
            ux.data_bindings.iter().map(|b| b.binding_id.as_str()),
            "dataBindings",
            "bindingId",
        );
        self.check_unique_ids(
            ux.action_bindings.iter().map(|b| b.binding_id.as_str()),
            "actionBindings",
            "bindingId",
        );
        self.check_unique_ids(
            ux.fields.iter().map(|f| f.field_id.as_str()),
            "fields",
            "fieldId",
        );
        self.check_unique_ids(
            ux.forms.iter().map(|f| f.form_id.as_str()),
            "forms",
            "formId",
        );
        self.check_unique_ids(
            ux.action_placements.iter().map(|p| p.placement_id.as_str()),
            "actionPlacements",
            "placementId",
        );
        self.check_unique_ids(
            ux.navigation_items.iter().map(|n| n.item_id.as_str()),
            "navigationItems",
            "itemId",
        );
        let (mut node_ids, mut section_ids, mut semantic_ids) =
            (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for (i, page) in ux.pages.iter().enumerate() {
            self.check_node_ids(
                &page.root,
                &format!("/payload/ux/pages/{i}/root"),
                &mut node_ids,
                &mut section_ids,
                &mut semantic_ids,
                None,
            );
        }
        for (i, ov) in ux.overrides.iter().enumerate() {
            if ov.target_semantic_id.trim().is_empty() {
                self.error(
                    &format!("/payload/ux/overrides/{i}/targetSemanticId"),
                    "override target id must not be blank",
                );
            }
        }
    }

    fn check_page_header_ids(&mut self) {
        let mut page_ids = BTreeSet::new();
        for (i, page) in self.ux.pages.iter().enumerate() {
            self.check_global_id(
                &mut page_ids,
                &page.page_id,
                &format!("/payload/ux/pages/{i}/pageId"),
            );
            if page.name.trim().is_empty() {
                self.error(
                    &format!("/payload/ux/pages/{i}/name"),
                    "page name must not be blank",
                );
            }
            let mut params = BTreeSet::new();
            for (pi, param) in page.context_params.iter().enumerate() {
                let pp = format!("/payload/ux/pages/{i}/contextParams/{pi}");
                if param.param_id.trim().is_empty() || !params.insert(param.param_id.as_str()) {
                    self.error(
                        &format!("{pp}/paramId"),
                        "context parameter ids must be nonblank and unique within a page",
                    );
                }
                if let Some(rk) = &param.runtime_key_of {
                    if !param.required || param.value_type != WidgetValueType::Text {
                        self.error(
                            &format!("{pp}/runtimeKeyOf"),
                            "runtimeKeyOf requires a required text context parameter",
                        );
                    }
                    self.resolve_ref(
                        &rk.id,
                        &rk.version,
                        &ArtifactKind::Entity,
                        &format!("{pp}/runtimeKeyOf"),
                    );
                }
            }
        }
    }

    fn check_unique_ids<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a str>,
        list: &str,
        field: &str,
    ) {
        let mut seen = BTreeSet::new();
        for (i, id) in ids.into_iter().enumerate() {
            self.check_global_id(&mut seen, id, &format!("/payload/ux/{list}/{i}/{field}"));
        }
    }

    fn check_global_id(&mut self, ids: &mut BTreeSet<String>, id: &str, path: &str) {
        if id.trim().is_empty() || !ids.insert(id.to_owned()) {
            self.error(
                path,
                "stable ids must be nonblank and unique across Widget UX",
            );
        }
    }

    fn check_node_ids(
        &mut self,
        node: &WidgetNode,
        path: &str,
        node_ids: &mut BTreeSet<String>,
        section_ids: &mut BTreeSet<String>,
        semantic_ids: &mut BTreeSet<String>,
        row_ctx: Option<&str>,
    ) {
        self.check_global_id(node_ids, &node.node_id, &format!("{path}/nodeId"));
        let child_ctx = if let WidgetComponent::List {
            data_binding_id,
            selection,
            ..
        } = &node.component
        {
            if self
                .list_selections
                .get(data_binding_id)
                .is_some_and(|e| e != selection)
            {
                self.error(
                    &format!("{path}/component/selection"),
                    "one data binding cannot use conflicting selection modes",
                );
            }
            self.list_selections
                .insert(data_binding_id.clone(), *selection);
            self.list_row_contexts.insert(data_binding_id.clone());
            Some(data_binding_id.as_str())
        } else if let WidgetComponent::Detail { data_binding_id } = &node.component {
            Some(data_binding_id.as_str())
        } else if let WidgetComponent::ChildGrid {
            data_binding_id: Some(bid),
            ..
        } = &node.component
        {
            self.list_row_contexts.insert(bid.clone());
            Some(bid.as_str())
        } else {
            row_ctx
        };
        if let WidgetComponent::Navigation { item_id } = &node.component {
            self.navigation_uses
                .entry(item_id.clone())
                .or_default()
                .push(row_ctx.map(str::to_owned));
        }
        if let WidgetComponent::Section { section } = &node.component {
            self.check_global_id(
                section_ids,
                &section.section_id,
                &format!("{path}/component/section/sectionId"),
            );
        }
        if let Some(sid) = &node.semantic_id {
            self.register_local_semantic(sid, &node.component, semantic_ids, path);
        }
        for (i, child) in node.children.iter().enumerate() {
            self.check_node_ids(
                child,
                &format!("{path}/children/{i}"),
                node_ids,
                section_ids,
                semantic_ids,
                child_ctx,
            );
        }
    }

    fn register_local_semantic(
        &mut self,
        sid: &str,
        component: &WidgetComponent,
        semantic_ids: &mut BTreeSet<String>,
        path: &str,
    ) {
        if sid.trim().is_empty()
            || !semantic_ids.insert(sid.to_owned())
            || set_has_str(&self.local_field_ids, sid)
        {
            self.error(
                &format!("{path}/semanticId"),
                "semantic ids must be nonblank and unique across Widget UX pages",
            );
        } else if self.semantic_nodes.contains_key(sid) {
            self.error(
                &format!("{path}/semanticId"),
                "semantic id collides with an imported component",
            );
        } else {
            self.local_semantic_ids.insert(sid.to_owned());
            let target_kind = if matches!(component, WidgetComponent::Field { .. }) {
                SemanticTargetKind::Control
            } else if matches!(component, WidgetComponent::Action { .. }) {
                SemanticTargetKind::Action
            } else {
                SemanticTargetKind::None
            };
            self.semantic_nodes.insert(
                sid.to_owned(),
                SemanticNode {
                    value_type: None,
                    option_key_type: None,
                    target_kind,
                    form_input_initialization: FormInputInitialization::default(),
                },
            );
        }
    }
}

fn add_use_edge(facts: &mut FactBag, src: &Usage, dst: &Usage) {
    let (s, d) = (encode_usage(src), encode_usage(dst));
    facts.add("use_edge", [s.as_str(), d.as_str()]);
}

fn add_input_edges(facts: &mut FactBag, src: &Usage, inputs: &WidgetExpressionInputs) {
    for id in [&inputs.record_binding_id, &inputs.selection_binding_id]
        .into_iter()
        .flatten()
    {
        add_use_edge(facts, src, &Usage::Binding(id.clone()));
    }
    if let Some(id) = &inputs.draft_form_id {
        add_use_edge(facts, src, &Usage::Form(id.clone()));
    }
}

fn emit_use_edges(ux: &norn_ir::WidgetUx, facts: &mut FactBag) {
    for (i, b) in ux.data_bindings.iter().enumerate() {
        let u = Usage::Binding(b.binding_id.clone());
        for (src_id, _) in binding_record_dependencies(b, i) {
            add_use_edge(facts, &u, &Usage::Binding(src_id.to_owned()));
        }
    }
    for b in &ux.action_bindings {
        add_input_edges(facts, &Usage::Action(b.binding_id.clone()), &b.inputs);
    }
    for f in &ux.fields {
        let u = Usage::Field(f.field_id.clone());
        match &f.target {
            WidgetFieldTarget::Property { property } => {
                add_use_edge(facts, &u, &Usage::Binding(property.binding_id.clone()));
            }
            WidgetFieldTarget::FormInput {
                form_id, initial, ..
            } => {
                add_use_edge(facts, &u, &Usage::Form(form_id.clone()));
                if let Some(p) = initial {
                    add_use_edge(facts, &u, &Usage::Binding(p.binding_id.clone()));
                }
            }
            WidgetFieldTarget::ParentProperty { form_id, .. }
            | WidgetFieldTarget::ChildRowProperty { form_id, .. } => {
                add_use_edge(facts, &u, &Usage::Form(form_id.clone()));
            }
        }
        if let Some(id) = &f.option_query_binding_id {
            add_use_edge(facts, &u, &Usage::Binding(id.clone()));
        }
        for c in [
            &f.conditions.visible_when,
            &f.conditions.required_when,
            &f.conditions.read_only_when,
        ]
        .into_iter()
        .flatten()
        {
            add_input_edges(facts, &u, &c.inputs);
        }
    }
    for form in &ux.forms {
        let u = Usage::Form(form.form_id.clone());
        add_use_edge(facts, &u, &Usage::Action(form.submit_binding_id.clone()));
        if let Some(id) = &form.data_binding_id {
            add_use_edge(facts, &u, &Usage::Binding(id.clone()));
        }
    }
    for pl in &ux.action_placements {
        let u = Usage::Placement(pl.placement_id.clone());
        add_use_edge(facts, &u, &Usage::Action(pl.binding_id.clone()));
        if let Some(id) = &pl.form_id {
            add_use_edge(facts, &u, &Usage::Form(id.clone()));
        }
        if let Some(id) = &pl.selection_binding_id {
            add_use_edge(facts, &u, &Usage::Binding(id.clone()));
        }
        if let Some(c) = &pl.enabled_when {
            add_input_edges(facts, &u, &c.inputs);
        }
    }
    for item in &ux.navigation_items {
        let u = Usage::Navigation(item.item_id.clone());
        if let Some(c) = &item.visible_when {
            add_input_edges(facts, &u, &c.inputs);
        }
        match &item.destination {
            WidgetNavigationDestination::Page { parameters, .. } => {
                for val in parameters.values() {
                    if let WidgetFilterValue::Record { property } = val {
                        add_use_edge(facts, &u, &Usage::Binding(property.binding_id.clone()));
                    }
                }
            }
            WidgetNavigationDestination::Object {
                data_binding_id, ..
            }
            | WidgetNavigationDestination::NativeProjection {
                data_binding_id, ..
            } => {
                add_use_edge(facts, &u, &Usage::Binding(data_binding_id.clone()));
            }
        }
    }
    for ov in &ux.overrides {
        if let WidgetOverrideValue::Visibility { condition } = &ov.value {
            add_input_edges(
                facts,
                &Usage::Semantic(ov.target_semantic_id.clone()),
                &condition.inputs,
            );
        }
    }
}

pub(super) fn binding_record_dependencies(
    binding: &WidgetDataBinding,
    index: usize,
) -> Vec<(&str, String)> {
    let path = format!("/payload/ux/dataBindings/{index}/query");
    match &binding.query {
        WidgetDataQuery::ObjectList { filters, .. } => filters
            .iter()
            .enumerate()
            .filter_map(|(i, f)| match &f.value {
                WidgetFilterValue::Record { property } => Some((
                    property.binding_id.as_str(),
                    format!("{path}/filters/{i}/value/property/bindingId"),
                )),
                WidgetFilterValue::Literal { .. } | WidgetFilterValue::ContextParameter { .. } => {
                    None
                }
            })
            .collect(),
        WidgetDataQuery::ObjectRuntimeDetail { .. } => Vec::new(),
        WidgetDataQuery::ObjectDetail { key } => {
            key.iter()
                .enumerate()
                .filter_map(|(i, m)| match &m.value {
                    WidgetFilterValue::Record { property } => Some((
                        property.binding_id.as_str(),
                        format!("{path}/key/{i}/value/property/bindingId"),
                    )),
                    WidgetFilterValue::Literal { .. }
                    | WidgetFilterValue::ContextParameter { .. } => None,
                })
                .collect()
        }
        WidgetDataQuery::LinkTraversal {
            source_binding_id, ..
        } => vec![(
            source_binding_id.as_str(),
            format!("{path}/sourceBindingId"),
        )],
    }
}
