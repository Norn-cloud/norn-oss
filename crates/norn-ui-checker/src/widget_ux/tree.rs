//! Field presentations, control/format compatibility, component-tree walks, and surface rules.

use std::collections::BTreeMap;

use norn_checker::entity_instance::EffectiveKind;
use norn_expr::Type;
use norn_expr::schema::Schema;
use norn_ir::{
    ActionEffectProgram, PropertyRef, PropertyType, WidgetActionLocation, WidgetActionPlacement,
    WidgetComponent, WidgetDataQuery, WidgetFieldControl, WidgetFieldFormat,
    WidgetFieldPresentation, WidgetFieldTarget, WidgetNode,
};

use super::child_grid::{ChildGridSpec, child_grid_component};
use super::types::{property_type, type_fits_schema};
use super::{
    ActionSurface, FormInputInitialization, SemanticNode, SemanticTargetKind, Usage, UxChecker,
};

fn set_has_pair(set: &std::collections::BTreeSet<(String, String)>, a: &str, b: &str) -> bool {
    set.contains(&(a.to_owned(), b.to_owned()))
}

fn field_target_key(t: &WidgetFieldTarget) -> Option<(u8, &str, &str, &str)> {
    match t {
        WidgetFieldTarget::Property { property } => Some((
            0,
            property.binding_id.as_str(),
            property.property_id.as_str(),
            "",
        )),
        WidgetFieldTarget::ParentProperty {
            form_id,
            input_name,
            property_id,
        } => Some((
            1,
            form_id.as_str(),
            input_name.as_str(),
            property_id.as_str(),
        )),
        WidgetFieldTarget::ChildRowProperty {
            form_id,
            collection_id,
            property_id,
        } => Some((
            2,
            form_id.as_str(),
            collection_id.as_str(),
            property_id.as_str(),
        )),
        WidgetFieldTarget::FormInput { .. } => None,
    }
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_tree_and_fields(&mut self) {
        for (i, field) in self.ux.fields.iter().enumerate() {
            self.check_field_presentation(field, &format!("/payload/ux/fields/{i}"));
        }
        for (pi, page) in self.ux.pages.iter().enumerate() {
            self.check_node(
                &page.root,
                &format!("/payload/ux/pages/{pi}/root"),
                ActionSurface::Page,
            );
        }
        self.check_field_inclusion_and_uniqueness();
        for (i, form) in self.ux.forms.iter().enumerate() {
            for (ni, name) in form.input_names.iter().enumerate() {
                if !set_has_pair(&self.presented_form_inputs, &form.form_id, name)
                    || !set_has_pair(&self.included_form_inputs, &form.form_id, name)
                {
                    self.error(
                        &format!("/payload/ux/forms/{i}/inputNames/{ni}"),
                        "each included form input needs exactly one field presentation",
                    );
                }
            }
        }
    }

    fn check_field_presentation(&mut self, field: &WidgetFieldPresentation, path: &str) {
        if field.label.is_blank() {
            self.error(
                &format!("{path}/label"),
                "field label must contain nonblank localized text",
            );
        }
        if field
            .help
            .as_ref()
            .is_some_and(|h| h.entries().iter().any(|(_, v)| v.trim().is_empty()))
        {
            self.error(
                &format!("{path}/help"),
                "help text values must not be blank",
            );
        }
        if field.format == Some(WidgetFieldFormat::MetricBuckets)
            && !matches!(&field.target, WidgetFieldTarget::Property { .. })
        {
            self.error(
                &format!("{path}/format"),
                "metric_buckets requires a display presentation bound to a json-ext property, not an input",
            );
        }
        match &field.target {
            WidgetFieldTarget::Property { property } => {
                self.check_property_field(field, property, path);
            }
            WidgetFieldTarget::FormInput {
                form_id,
                input_name,
                initial,
            } => self.check_form_input_field(field, form_id, input_name, initial.as_ref(), path),
            WidgetFieldTarget::ParentProperty {
                form_id,
                input_name,
                property_id,
            } => self.check_parent_property_field(field, form_id, input_name, property_id, path),
            WidgetFieldTarget::ChildRowProperty {
                form_id,
                collection_id,
                property_id,
            } => {
                self.check_child_row_field(field, form_id, collection_id, property_id, path);
            }
        }
        self.check_optional_condition(
            field.conditions.visible_when.as_ref(),
            &format!("{path}/visibleWhen"),
        );
        self.check_optional_condition(
            field.conditions.required_when.as_ref(),
            &format!("{path}/requiredWhen"),
        );
        self.check_optional_condition(
            field.conditions.read_only_when.as_ref(),
            &format!("{path}/readOnlyWhen"),
        );
    }

    fn check_property_field(
        &mut self,
        field: &WidgetFieldPresentation,
        property: &PropertyRef,
        path: &str,
    ) {
        let resolved = self.resolve_property(property, &format!("{path}/target/property"));
        if field.format == Some(WidgetFieldFormat::MetricBuckets)
            && let Some(r) = resolved
            && !matches!(&r.kind, EffectiveKind::Base(PropertyType::JsonExt { .. }))
        {
            self.error(
                &format!("{path}/format"),
                "metric_buckets requires a display presentation bound to a json-ext property",
            );
        }
        if let Some(ty) = resolved.and_then(property_type) {
            if !self.value_source_available_at(&property.binding_id, path, None)
                && self
                    .usage_surfaces
                    .contains_key(&Usage::Field(field.field_id.clone()))
            {
                self.error(
                    path,
                    "field value requires an available detail, row, or single-selection record at every rendering site",
                );
            }
            self.check_control_type(
                field.control,
                field.format,
                field.option_query_binding_id.as_deref(),
                &ty,
                path,
            );
        } else if let Some(bid) = &field.option_query_binding_id
            && !self.is_bounded_list_binding(bid)
        {
            self.error(
                &format!("{path}/optionQueryBindingId"),
                "option query must be a bounded list or traversal binding",
            );
        }
    }

    fn check_form_input_field(
        &mut self,
        field: &WidgetFieldPresentation,
        form_id: &str,
        input_name: &str,
        initial: Option<&PropertyRef>,
        path: &str,
    ) {
        let Some(form) = self.forms.get(form_id).copied() else {
            self.error(
                &format!("{path}/target/formId"),
                "form input target names an unknown form",
            );
            return;
        };
        if !form.input_names.iter().any(|n| n == input_name) {
            self.error(
                &format!("{path}/target/inputName"),
                "form input target is not included by its form",
            );
        }
        let Some(ab) = self
            .action_bindings
            .get(form.submit_binding_id.as_str())
            .copied()
        else {
            self.error(
                &format!("{path}/target/formId"),
                "form input submit binding does not exist",
            );
            return;
        };
        let Some((schema, required)) = self
            .actions
            .get(ab.binding_id.as_str())
            .and_then(|a| a.fields.get(input_name))
            .cloned()
        else {
            self.error(
                &format!("{path}/target/inputName"),
                "form input does not resolve in the submit ActionIR schema",
            );
            return;
        };
        if self.action_for_form(form).is_some_and(|a| {
            matches!(
                a.root.effect_program.as_ref(),
                Some(ActionEffectProgram::MutateParentWithRows { parent_values_field, row_ops_field, .. })
                    if input_name == parent_values_field || input_name == row_ops_field
            )
        }) {
            self.error(
                &format!("{path}/target/inputName"),
                "parent values and row operations are composed by nested fields and ChildGrid, not scalar form inputs",
            );
        }
        let input_ty = self.schema_control_type(&schema);
        self.check_control_type(
            field.control,
            field.format,
            field.option_query_binding_id.as_deref(),
            &input_ty,
            path,
        );
        let has_src =
            initial.is_some_and(|init| self.check_form_initial(form, init, &schema, path));
        let init_state = match (required, has_src) {
            (false, _) => FormInputInitialization::NotRequired,
            (true, false) => FormInputInitialization::RequiredMissingSource,
            (true, true) => FormInputInitialization::RequiredWithSource,
        };
        self.check_display_initialization(
            field.control,
            init_state,
            &format!("{path}/target/initial"),
        );
        self.form_input_initialization
            .insert(field.field_id.clone(), init_state);
        if !self
            .presented_form_inputs
            .insert((form_id.to_owned(), input_name.to_owned()))
        {
            self.error(
                &format!("{path}/target"),
                "a form input must have exactly one field presentation",
            );
        }
    }

    fn check_form_initial(
        &mut self,
        form: &norn_ir::WidgetForm,
        initial: &PropertyRef,
        schema: &Schema,
        path: &str,
    ) -> bool {
        let mut ok = true;
        let matches_form = form.data_binding_id.as_deref() == Some(initial.binding_id.as_str());
        if !matches_form {
            ok = false;
            if form.data_binding_id.is_none() {
                self.error(
                    &format!("{path}/target/initial"),
                    "form input prefill requires a form record binding",
                );
            } else {
                self.error(
                    &format!("{path}/target/initial/bindingId"),
                    "prefill property must belong to the form's declared record binding",
                );
            }
        } else if !self.value_source_available_at(&initial.binding_id, path, Some(form)) {
            ok = false;
            self.error(
                &format!("{path}/target/initial"),
                "prefill record value is unavailable from the form's record source",
            );
        }
        let ip = format!("{path}/target/initial");
        if let Some(prop) = self.resolve_property(initial, &ip) {
            if let Some(ty) = property_type(prop) {
                if !type_fits_schema(&ty, schema) {
                    ok = false;
                    self.error(
                        &ip,
                        "prefill property type does not fit the ActionIR form input",
                    );
                }
            } else {
                ok = false;
            }
        } else {
            ok = false;
        }
        ok
    }

    fn check_field_inclusion_and_uniqueness(&self) {
        let mut counts: BTreeMap<(u8, &str, &str, &str), usize> = BTreeMap::new();
        for f in &self.ux.fields {
            if let Some(k) = field_target_key(&f.target) {
                let c = counts.entry(k).or_insert(0);
                *c = c.saturating_add(1);
            }
        }
        for (i, field) in self.ux.fields.iter().enumerate() {
            let path = format!("/payload/ux/fields/{i}");
            let unique =
                field_target_key(&field.target).is_none_or(|k| counts.get(&k).copied() == Some(1));
            self.check_one_field_inclusion(field, unique, &path);
        }
        for (bid, pid) in &self.included_fields {
            if counts.get(&(0, bid.as_str(), pid.as_str(), "")).copied() != Some(1) {
                self.error(
                    "/payload/ux/fields",
                    format!(
                        "included property {bid}.{pid} requires exactly one field presentation"
                    ),
                );
            }
        }
    }

    fn check_one_field_inclusion(&self, field: &WidgetFieldPresentation, unique: bool, path: &str) {
        let dup_msg = match &field.target {
            WidgetFieldTarget::Property { property } => {
                if !set_has_pair(
                    &self.included_fields,
                    &property.binding_id,
                    &property.property_id,
                ) {
                    self.error(path, "property presentation is not explicitly included by a section, list, or field component");
                }
                Some("each included property must have exactly one field presentation")
            }
            WidgetFieldTarget::FormInput {
                form_id,
                input_name,
                ..
            } => {
                if !set_has_pair(&self.included_form_inputs, form_id, input_name) {
                    self.error(
                        path,
                        "form input presentation is not included by its form component",
                    );
                }
                None
            }
            WidgetFieldTarget::ParentProperty {
                form_id,
                input_name,
                ..
            } => {
                if !set_has_pair(&self.included_form_inputs, form_id, input_name) {
                    self.error(
                        path,
                        "parent property presentation is not included by its matching form",
                    );
                }
                Some("each nested parent property must have exactly one field presentation")
            }
            WidgetFieldTarget::ChildRowProperty {
                form_id,
                collection_id,
                ..
            } => {
                if !child_grid_component(self.ux, form_id, collection_id).is_some_and(|c| {
                    matches!(c, WidgetComponent::ChildGrid { field_ids, .. } if field_ids.iter().any(|id| id == &field.field_id))
                }) {
                    self.error(path, "child-row property presentation is not included by its matching ChildGrid.fieldIds");
                }
                Some("each child-row property must have exactly one field presentation")
            }
        };
        if !unique && let Some(msg) = dup_msg {
            self.error(path, msg);
        }
    }

    pub(super) fn check_display_initialization(
        &self,
        control: WidgetFieldControl,
        init: FormInputInitialization,
        path: &str,
    ) {
        if control == WidgetFieldControl::Display
            && init == FormInputInitialization::RequiredMissingSource
        {
            self.error(
                path,
                "required display form input must have a valid initial record value",
            );
        }
    }

    fn check_node(&mut self, node: &WidgetNode, path: &str, surface: ActionSurface) {
        if !self.check_node_component(node, path, &surface) {
            return;
        }
        self.check_children(node, path);
        let child_surface = match &node.component {
            WidgetComponent::List {
                data_binding_id, ..
            } => ActionSurface::List(data_binding_id.clone()),
            WidgetComponent::Detail { data_binding_id } => {
                ActionSurface::Detail(data_binding_id.clone())
            }
            WidgetComponent::Form { form_id } | WidgetComponent::ChildGrid { form_id, .. } => {
                ActionSurface::Form(form_id.clone())
            }
            WidgetComponent::Section { .. }
            | WidgetComponent::Dialog { .. }
            | WidgetComponent::Field { .. }
            | WidgetComponent::Action { .. }
            | WidgetComponent::Navigation { .. }
            | WidgetComponent::Control { .. }
            | WidgetComponent::Catalog { .. }
            | WidgetComponent::Composition { .. } => surface,
        };
        for (i, child) in node.children.iter().enumerate() {
            self.check_node(
                child,
                &format!("{path}/children/{i}"),
                child_surface.clone(),
            );
        }
    }

    fn check_node_component(
        &mut self,
        node: &WidgetNode,
        path: &str,
        surface: &ActionSurface,
    ) -> bool {
        match &node.component {
            WidgetComponent::Section { section } => {
                if section.label.is_blank() {
                    self.error(
                        &format!("{path}/component/section/label"),
                        "section label must contain nonblank localized text",
                    );
                }
                for (i, prop) in section.fields.iter().enumerate() {
                    self.include_property(prop, &format!("{path}/component/section/fields/{i}"));
                }
            }
            WidgetComponent::List {
                data_binding_id,
                fields,
                ..
            } => {
                self.check_list_node(data_binding_id, fields, path);
            }
            WidgetComponent::Detail { data_binding_id } => {
                let ok = self
                    .bindings
                    .get(data_binding_id.as_str())
                    .is_some_and(|b| {
                        matches!(
                            &b.query,
                            WidgetDataQuery::ObjectDetail { .. }
                                | WidgetDataQuery::ObjectRuntimeDetail { .. }
                        )
                    });
                if !ok {
                    self.error(
                        &format!("{path}/component/dataBindingId"),
                        "detail component requires an object-detail binding",
                    );
                }
            }
            WidgetComponent::Form { form_id } => {
                if !self.forms.contains_key(form_id.as_str()) {
                    self.error(
                        &format!("{path}/component/formId"),
                        "form component names an unknown form",
                    );
                }
            }
            WidgetComponent::ChildGrid {
                form_id,
                label,
                collection_id,
                ordering_key,
                data_binding_id,
                row_ops_input_name,
                max_rows,
                field_ids,
            } => {
                let spec = ChildGridSpec {
                    form_id,
                    label,
                    collection_id,
                    ordering_key,
                    data_binding_id: data_binding_id.as_deref(),
                    row_ops_input_name,
                    max_rows: max_rows.0,
                    field_ids,
                };
                self.check_child_grid(&spec, surface, path);
            }
            WidgetComponent::Field { field_id } => {
                return self.check_field_node(node, field_id, surface, path);
            }
            WidgetComponent::Action { placement_id } => {
                if let Some(pl) = self.placements.get(placement_id.as_str()).copied() {
                    self.check_action_surface(
                        pl,
                        surface,
                        &format!("{path}/component/placementId"),
                    );
                    self.referenced_placements.insert(placement_id.clone());
                }
            }
            WidgetComponent::Navigation { item_id } => {
                if !self
                    .ux
                    .navigation_items
                    .iter()
                    .any(|it| it.item_id == *item_id)
                {
                    self.error(
                        &format!("{path}/component/itemId"),
                        "navigation component names an unknown item",
                    );
                }
            }
            WidgetComponent::Composition { .. }
            | WidgetComponent::Dialog { .. }
            | WidgetComponent::Control { .. }
            | WidgetComponent::Catalog { .. } => {}
        }
        true
    }

    fn check_list_node(&mut self, data_binding_id: &str, fields: &[PropertyRef], path: &str) {
        if !self.is_bounded_list_binding(data_binding_id) {
            self.error(
                &format!("{path}/component/dataBindingId"),
                "list component requires an existing bounded list or traversal binding",
            );
        }
        for (i, prop) in fields.iter().enumerate() {
            if prop.binding_id != data_binding_id {
                self.error(
                    &format!("{path}/component/fields/{i}/bindingId"),
                    "list field must belong to the list binding",
                );
            }
            self.include_property(prop, &format!("{path}/component/fields/{i}"));
        }
    }

    fn check_field_node(
        &mut self,
        node: &WidgetNode,
        field_id: &str,
        surface: &ActionSurface,
        path: &str,
    ) -> bool {
        let fp = format!("{path}/component/fieldId");
        let Some(field) = self
            .ux
            .fields
            .iter()
            .find(|f| f.field_id == field_id)
            .cloned()
        else {
            self.error(&fp, "field component names an unknown presentation");
            return false;
        };
        if !self.used_field_ids.insert(field_id.to_owned()) {
            self.error(
                &fp,
                "field presentation may appear only once in the component tree",
            );
        }
        let opt = field
            .option_query_binding_id
            .as_deref()
            .and_then(|id| self.option_binding_key_type(id, &fp));
        let sid = node.semantic_id.as_deref();
        match &field.target {
            WidgetFieldTarget::Property { property } => {
                if matches!(surface, ActionSurface::Form(_)) {
                    self.error(
                        &fp,
                        "form children must present form inputs, not arbitrary object properties",
                    );
                }
                self.included_fields
                    .insert((property.binding_id.clone(), property.property_id.clone()));
                let ty = self.resolve_property(property, &fp).and_then(property_type);
                self.register_field_semantics(&field.field_id, sid, ty, opt, None, path);
            }
            WidgetFieldTarget::FormInput {
                form_id,
                input_name,
                ..
            } => {
                self.check_form_input_node(
                    &field.field_id,
                    sid,
                    (form_id, input_name),
                    surface,
                    opt,
                    (path, &fp),
                );
            }
            WidgetFieldTarget::ParentProperty {
                form_id,
                input_name,
                property_id,
            } => {
                if !matches!(surface, ActionSurface::Form(pf) if pf == form_id) {
                    self.error(
                        &fp,
                        "parent property field must be a child of its matching form component",
                    );
                }
                self.included_form_inputs
                    .insert((form_id.clone(), input_name.clone()));
                let ty = self
                    .forms
                    .get(form_id.as_str())
                    .and_then(|f| self.action_for_form(f))
                    .and_then(|a| self.parent_object(a))
                    .and_then(|o| o.property(property_id).cloned())
                    .and_then(|p| property_type(&p));
                self.register_field_semantics(&field.field_id, sid, ty, opt, None, path);
            }
            WidgetFieldTarget::ChildRowProperty { .. } => {
                self.error(&fp, "child-row property fields are rendered by ChildGrid.fieldIds, not standalone field nodes");
            }
        }
        true
    }

    fn check_form_input_node(
        &mut self,
        field_id: &str,
        sid: Option<&str>,
        (form_id, input_name): (&str, &str),
        surface: &ActionSurface,
        opt: Option<Type>,
        (path, fp): (&str, &str),
    ) {
        if !matches!(surface, ActionSurface::Form(pf) if pf == form_id) {
            self.error(
                fp,
                "form input field must be a child of its matching form component",
            );
        }
        if !self
            .included_form_inputs
            .insert((form_id.to_owned(), input_name.to_owned()))
        {
            self.error(fp, "form input may be presented only once in its form");
        }
        let schema = self
            .forms
            .get(form_id)
            .and_then(|f| self.action_for_form(f))
            .and_then(|a| a.fields.get(input_name))
            .map(|(s, _)| s.clone());
        let (ty, init) = match schema {
            Some(s) => (
                Some(self.schema_control_type(&s)),
                Some(
                    self.form_input_initialization
                        .get(field_id)
                        .copied()
                        .unwrap_or_default(),
                ),
            ),
            None => (None, None),
        };
        self.register_field_semantics(
            field_id,
            ty.is_some().then_some(sid).flatten(),
            ty,
            opt,
            init,
            path,
        );
    }

    fn register_field_semantics(
        &mut self,
        field_id: &str,
        node_semantic_id: Option<&str>,
        ty: Option<Type>,
        opt: Option<Type>,
        init: Option<FormInputInitialization>,
        path: &str,
    ) {
        self.register_semantic_node(
            field_id,
            ty.clone(),
            SemanticTargetKind::Control,
            opt.clone(),
            &format!("{path}/component/fieldId"),
        );
        if let Some(i) = init
            && let Some(n) = self.semantic_nodes.get_mut(field_id)
        {
            n.form_input_initialization = i;
        }
        if let Some(sid) = node_semantic_id {
            self.register_semantic_node(
                sid,
                ty,
                SemanticTargetKind::Control,
                opt,
                &format!("{path}/semanticId"),
            );
            if let Some(i) = init
                && let Some(n) = self.semantic_nodes.get_mut(sid)
            {
                n.form_input_initialization = i;
            }
        }
    }

    pub(super) fn check_action_surface(
        &self,
        pl: &WidgetActionPlacement,
        surface: &ActionSurface,
        path: &str,
    ) {
        let ok = match surface {
            ActionSurface::List(bid) => {
                let list_loc = matches!(
                    pl.location,
                    WidgetActionLocation::Row | WidgetActionLocation::Selection
                );
                if list_loc && pl.selection_binding_id.as_deref() != Some(bid.as_str()) {
                    self.error(
                        path,
                        "row and selection actions must name the containing list binding",
                    );
                }
                list_loc
            }
            ActionSurface::Detail(bid) => {
                if self
                    .action_bindings
                    .get(pl.binding_id.as_str())
                    .and_then(|b| b.inputs.record_binding_id.as_deref())
                    .is_some_and(|r| r != bid.as_str())
                {
                    self.error(
                        path,
                        "detail action input.record must match its containing detail binding",
                    );
                }
                pl.location == WidgetActionLocation::Detail
            }
            ActionSurface::Form(fid) => {
                if self
                    .forms
                    .get(fid.as_str())
                    .is_some_and(|f| f.submit_binding_id == pl.binding_id)
                {
                    self.error(
                        path,
                        "a form cannot place its own submit action as a secondary footer action",
                    );
                }
                if self
                    .action_bindings
                    .get(pl.binding_id.as_str())
                    .and_then(|b| b.inputs.draft_form_id.as_deref())
                    .is_some_and(|d| d != fid)
                {
                    self.error(
                        path,
                        "form footer draft input must name its containing form",
                    );
                }
                pl.location == WidgetActionLocation::FormFooter && pl.form_id.is_none()
            }
            ActionSurface::Page => pl.location == WidgetActionLocation::Toolbar,
        };
        if !ok {
            self.error(
                path,
                "action location must match its containing page, list, detail, or form surface",
            );
        }
    }

    fn check_children(&mut self, node: &WidgetNode, path: &str) {
        let valid = match &node.component {
            WidgetComponent::Section { .. }
            | WidgetComponent::Detail { .. }
            | WidgetComponent::Dialog { .. } => true,
            WidgetComponent::List { .. } => node.children.iter().all(|c| {
                matches!(
                    &c.component,
                    WidgetComponent::Action { .. } | WidgetComponent::Navigation { .. }
                )
            }),
            WidgetComponent::Form { .. } => node.children.iter().all(|c| {
                matches!(
                    &c.component,
                    WidgetComponent::Field { .. }
                        | WidgetComponent::Action { .. }
                        | WidgetComponent::ChildGrid { .. }
                )
            }),
            WidgetComponent::Catalog { .. } => {
                node.children.is_empty()
                    || crate::ui_sdk::primitive_of(node)
                        .is_some_and(|(_, p)| p.parts.contains("content"))
            }
            WidgetComponent::Field { .. }
            | WidgetComponent::ChildGrid { .. }
            | WidgetComponent::Action { .. }
            | WidgetComponent::Navigation { .. }
            | WidgetComponent::Control { .. }
            | WidgetComponent::Composition { .. } => node.children.is_empty(),
        };
        if !valid {
            self.error(
                &format!("{path}/children"),
                "component children do not match the closed tree composition rules",
            );
        }
        if matches!(&node.component, WidgetComponent::Form { .. }) {
            for child in &node.children {
                if let WidgetComponent::Action { placement_id } = &child.component
                    && !self
                        .placements
                        .get(placement_id.as_str())
                        .is_some_and(|p| p.location == WidgetActionLocation::FormFooter)
                {
                    self.error(
                        &format!("{path}/children"),
                        "form children may contain only secondary form_footer actions",
                    );
                }
            }
        }
    }

    fn include_property(&mut self, property: &PropertyRef, path: &str) {
        let Some(resolved) = self.resolve_property(property, path) else {
            return;
        };
        self.included_fields
            .insert((property.binding_id.clone(), property.property_id.clone()));
        let pres: Vec<(String, Option<String>)> = self
            .ux
            .fields
            .iter()
            .filter_map(|f| match &f.target {
                WidgetFieldTarget::Property { property: t } if t == property => {
                    Some((f.field_id.clone(), f.option_query_binding_id.clone()))
                }
                WidgetFieldTarget::Property { .. }
                | WidgetFieldTarget::FormInput { .. }
                | WidgetFieldTarget::ParentProperty { .. }
                | WidgetFieldTarget::ChildRowProperty { .. } => None,
            })
            .collect();
        if pres.len() != 1 {
            self.error(
                path,
                "explicitly included property must have exactly one field presentation",
            );
        } else if let Some((fid, opt_bid)) = pres.first() {
            let opt = opt_bid
                .as_deref()
                .and_then(|id| self.option_binding_key_type(id, path));
            self.register_semantic_node(
                fid,
                property_type(resolved),
                SemanticTargetKind::Control,
                opt,
                path,
            );
        }
    }

    pub(super) fn register_semantic_node(
        &mut self,
        id: &str,
        value_type: Option<Type>,
        target_kind: SemanticTargetKind,
        option_key_type: Option<Type>,
        path: &str,
    ) {
        if let Some(mut existing) = self.semantic_nodes.remove(id) {
            let is_local = self.local_semantic_ids.contains(id);
            if existing.target_kind != SemanticTargetKind::None {
                let same = existing.target_kind == target_kind
                    && if is_local {
                        existing.value_type.is_none() || existing.value_type == value_type
                    } else {
                        existing.value_type == value_type
                            && existing.option_key_type == option_key_type
                    };
                if same {
                    if is_local {
                        existing.value_type = value_type;
                        existing.option_key_type = option_key_type;
                    }
                    self.semantic_nodes.insert(id.to_owned(), existing);
                    return;
                }
                self.semantic_nodes.insert(id.to_owned(), existing);
                self.error(
                    path,
                    "semantic component id resolves to conflicting field definitions",
                );
                return;
            }
            self.semantic_nodes.insert(id.to_owned(), existing);
            self.error(
                path,
                if is_local {
                    "field id collides with a non-field semantic component id"
                } else {
                    "field id collides with another semantic component id"
                },
            );
            return;
        }
        self.semantic_nodes.insert(
            id.to_owned(),
            SemanticNode {
                value_type,
                option_key_type,
                target_kind,
                form_input_initialization: FormInputInitialization::default(),
            },
        );
    }
}
