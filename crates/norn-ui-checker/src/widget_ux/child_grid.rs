//! Owned child-row grid validation and tree component lookup helpers.

use std::collections::BTreeSet;

use norn_checker::entity_instance::EffectiveKind;
use norn_expr::Type;
use norn_expr::schema::Schema;
use norn_ir::{
    ActionEffectProgram, PropertyType, WidgetComponent, WidgetDataQuery, WidgetFieldControl,
    WidgetFieldPresentation, WidgetFieldTarget, WidgetFormMode, WidgetNode, WidgetText, WidgetUx,
};

use super::types::property_type;
use super::{ActionSurface, UxChecker, has_initial_lifecycle_default};

pub(super) struct ChildGridSpec<'a> {
    pub(super) form_id: &'a str,
    pub(super) label: &'a WidgetText,
    pub(super) collection_id: &'a str,
    pub(super) ordering_key: &'a str,
    pub(super) data_binding_id: Option<&'a str>,
    pub(super) row_ops_input_name: &'a str,
    pub(super) max_rows: u64,
    pub(super) field_ids: &'a [String],
}

fn set_has_str(set: &BTreeSet<String>, value: &str) -> bool {
    set.contains(value)
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_child_grid(
        &mut self,
        spec: &ChildGridSpec<'_>,
        surface: &ActionSurface,
        path: &str,
    ) {
        if spec.label.is_blank() {
            self.error(
                &format!("{path}/component/label"),
                "child grid label must contain nonblank localized text",
            );
        }
        if !self
            .child_grid_collections
            .insert((spec.form_id.to_owned(), spec.collection_id.to_owned()))
        {
            self.error(
                &format!("{path}/component/collectionId"),
                "one form may render an owned collection in only one child grid",
            );
        }
        if !matches!(surface, ActionSurface::Form(pf) if pf == spec.form_id) {
            self.error(
                &format!("{path}/component/formId"),
                "child grid must be a child of its matching form component",
            );
        }
        let Some(form) = self.forms.get(spec.form_id).copied() else {
            self.error(
                &format!("{path}/component/formId"),
                "child grid names an unknown form",
            );
            return;
        };
        let Some(action) = self.action_for_form(form).cloned() else {
            self.error(
                &format!("{path}/component/formId"),
                "child grid form action is unavailable",
            );
            return;
        };
        let Some(ActionEffectProgram::MutateParentWithRows {
            entity_artifact_id,
            entity_artifact_version,
            row_ops_field,
            collections,
            ..
        }) = action.root.effect_program.as_ref()
        else {
            self.error(
                &format!("{path}/component"),
                "child grid requires a parent-and-rows submit action",
            );
            return;
        };
        if spec.row_ops_input_name != row_ops_field
            || !form
                .input_names
                .iter()
                .any(|n| n == spec.row_ops_input_name)
            || !action
                .fields
                .get(spec.row_ops_input_name)
                .is_some_and(|(s, _)| matches!(s, Schema::Json))
        {
            self.error(
                &format!("{path}/component/rowOpsInputName"),
                "child grid must populate the included bounded JSON input declared by its submit action",
            );
        }
        self.included_form_inputs
            .insert((spec.form_id.to_owned(), spec.row_ops_input_name.to_owned()));
        self.presented_form_inputs
            .insert((spec.form_id.to_owned(), spec.row_ops_input_name.to_owned()));
        let Some(parent) = self.parent_object(&action) else {
            self.error(
                &format!("{path}/component/collectionId"),
                "parent effect entity is unavailable",
            );
            return;
        };
        self.check_child_grid_collection(
            form,
            &action,
            spec,
            &parent,
            (entity_artifact_id, entity_artifact_version, collections),
            path,
        );
    }

    fn check_child_grid_collection(
        &mut self,
        form: &norn_ir::WidgetForm,
        action: &super::ParsedAction,
        spec: &ChildGridSpec<'_>,
        parent: &norn_checker::entity_instance::EffectiveObjectType,
        (entity_artifact_id, entity_artifact_version, collections): (
            &str,
            &str,
            &[norn_ir::OwnedCollectionAction],
        ),
        path: &str,
    ) {
        let Some(collection) = parent
            .owned_collections
            .iter()
            .find(|c| c.id.as_str() == spec.collection_id)
            .cloned()
        else {
            self.error(
                &format!("{path}/component/collectionId"),
                "child grid names no owned collection on its action entity",
            );
            return;
        };
        if spec.ordering_key != collection.ordering_key.as_str() {
            self.error(
                &format!("{path}/component/orderingKey"),
                "child grid orderingKey must match the owned collection's declared ordering property",
            );
        }
        if !collections
            .iter()
            .any(|d| d.id.as_str() == spec.collection_id)
        {
            self.error(
                &format!("{path}/component/collectionId"),
                "submit action has no trusted behavior declaration for this collection",
            );
        }
        if spec.max_rows == 0 || spec.max_rows > collection.max_rows.0 {
            self.error(
                &format!("{path}/component/maxRows"),
                "child grid maxRows must be positive and no greater than the entity collection bound",
            );
        }
        if !self.check_child_grid_binding_mode(
            form,
            spec,
            &collection,
            (entity_artifact_id, entity_artifact_version),
            path,
        ) {
            return;
        }
        let Some(child) = self.child_object(action, spec.collection_id) else {
            self.error(
                &format!("{path}/component/collectionId"),
                "owned child object type is unavailable",
            );
            return;
        };
        self.check_child_grid_schema(&child, &collection, path);
        let derived = collections
            .iter()
            .find(|d| d.id.as_str() == spec.collection_id)
            .map(|d| &d.derive);
        self.check_child_grid_fields(spec, &child, &collection, derived, path);
    }

    fn check_child_grid_fields(
        &mut self,
        spec: &ChildGridSpec<'_>,
        child: &norn_checker::entity_instance::EffectiveObjectType,
        collection: &norn_ir::OwnedChildCollection,
        derived: Option<
            &std::collections::BTreeMap<norn_ir::PropertyId, norn_ir::v2::core::CoreProgram>,
        >,
        path: &str,
    ) {
        let (mut grid_fields, mut editable) = (BTreeSet::new(), BTreeSet::new());
        for (i, fid) in spec.field_ids.iter().enumerate() {
            let fpath = format!("{path}/component/fieldIds/{i}");
            if !grid_fields.insert(fid.as_str()) {
                self.error(&fpath, "child grid field ids must be unique");
                continue;
            }
            let Some(field) = self.ux.fields.iter().find(|f| f.field_id == *fid).cloned() else {
                self.error(
                    &fpath,
                    "child grid field id does not name a field presentation",
                );
                continue;
            };
            if !self.used_field_ids.insert(fid.clone()) {
                self.error(
                    &fpath,
                    "field presentation may appear only once across the widget tree and grids",
                );
            }
            let WidgetFieldTarget::ChildRowProperty {
                form_id: tf,
                collection_id: tc,
                property_id,
            } = &field.target
            else {
                self.error(&fpath, "child grid field must target a child-row property");
                continue;
            };
            if tf != spec.form_id || tc != spec.collection_id {
                self.error(
                    &fpath,
                    "child grid field target must name the same form and owned collection",
                );
                continue;
            }
            let Some(prop) = child.property(property_id) else {
                self.error(
                    &fpath,
                    "child grid field property does not exist on the child object type",
                );
                continue;
            };
            let Some(vt) = property_type(prop) else {
                self.error(&fpath, "child grid field property has an unresolved type");
                continue;
            };
            let ro = property_id == collection.row_id_property.as_str()
                || property_id == collection.ordering_key.as_str()
                || prop.is_computed()
                || child.lifecycle(property_id).is_some()
                || derived.is_some_and(|d| d.contains_key(&prop.id));
            if ro && field.control != WidgetFieldControl::Display {
                self.error(&fpath, "row id, ordering key, computed, lifecycle-managed child properties may only be displayed read-only; action-derived properties must also be display-only");
            }
            if !ro
                && field.control != WidgetFieldControl::Display
                && field.conditions.visible_when.is_none()
                && field.conditions.read_only_when.is_none()
            {
                editable.insert(property_id.clone());
            }
            self.check_control_type(
                field.control,
                field.format,
                field.option_query_binding_id.as_deref(),
                &vt,
                &fpath,
            );
            let opt = field
                .option_query_binding_id
                .as_deref()
                .and_then(|id| self.option_binding_key_type(id, &fpath));
            self.register_semantic_node(
                fid,
                Some(vt),
                super::SemanticTargetKind::Control,
                opt,
                &fpath,
            );
        }
        for prop in child.properties.iter().filter(|p| {
            !p.nullable
                && !p.is_computed()
                && p.default().is_none()
                && child.lifecycle(p.id.as_str()).is_none()
                && p.id != collection.row_id_property
                && p.id != collection.ordering_key
                && !derived.is_some_and(|d| d.contains_key(&p.id))
        }) {
            if !set_has_str(&editable, prop.id.as_str()) {
                self.error(
                    &format!("{path}/component/fieldIds"),
                    format!(
                        "child grid must expose required child property {:?} as an unconditional editable field, or provide a declared default or derivation, so Add can create a complete row",
                        prop.id.as_str()
                    ),
                );
            }
        }
    }

    fn check_child_grid_binding_mode(
        &mut self,
        form: &norn_ir::WidgetForm,
        spec: &ChildGridSpec<'_>,
        collection: &norn_ir::OwnedChildCollection,
        parent_entity: (&str, &str),
        path: &str,
    ) -> bool {
        let p = format!("{path}/component/dataBindingId");
        match (form.mode, spec.data_binding_id) {
            (WidgetFormMode::Edit, Some(bid)) => {
                let pbid = form.data_binding_id.as_deref();
                let Some(binding) = self.bindings.get(bid).copied().cloned() else {
                    self.error(&p, "child grid traversal binding does not exist");
                    return false;
                };
                let exact = matches!(
                    &binding.query,
                    WidgetDataQuery::LinkTraversal {
                        source_binding_id, link_id, max_depth, max_rows, page,
                    } if Some(source_binding_id.as_str()) == pbid
                        && link_id == spec.collection_id
                        && max_depth.0 == 1
                        && max_rows.0 >= collection.max_rows.0
                        && page.max_size.0 >= collection.max_rows.0
                );
                if !exact {
                    self.error(&p, "edit grid requires a complete, bounded depth-one traversal of its owned link from the matching parent form binding");
                }
                if self
                    .entity_object_name(&binding.object, &format!("{p}/object"))
                    .as_deref()
                    != Some(collection.child_type.as_str())
                {
                    self.error(
                        &format!("{p}/object"),
                        "child grid traversal must read the exact owned child object type",
                    );
                }
                if let Some(pbid) = pbid
                    && self.bindings.get(pbid).is_none_or(|pb| {
                        pb.object.id != parent_entity.0 || pb.object.version != parent_entity.1
                    })
                {
                    self.error(
                        &p,
                        "child traversal source must bind the action's exact parent entity artifact",
                    );
                }
            }
            (WidgetFormMode::Edit, None) => {
                self.error(
                    &p,
                    "edit grid requires an authoritative owned-row traversal snapshot",
                );
            }
            (WidgetFormMode::Create, Some(_)) => {
                self.error(
                    &p,
                    "create grid starts empty and must not read rows from an uncommitted parent",
                );
            }
            (WidgetFormMode::Create, None) => {}
            (WidgetFormMode::ActionInput, _) => {
                self.error(
                    &format!("{path}/component/formId"),
                    "child grid cannot belong to an action_input form",
                );
            }
        }
        true
    }

    fn check_child_grid_schema(
        &self,
        child: &norn_checker::entity_instance::EffectiveObjectType,
        collection: &norn_ir::OwnedChildCollection,
        path: &str,
    ) {
        for lc in &child.lifecycles {
            let pid = lc.lifecycle.property.as_str();
            if let Some(prop) = child.property(pid)
                && !has_initial_lifecycle_default(prop, &lc.lifecycle.initial)
            {
                self.error(
                    &format!("{path}/component/fieldIds"),
                    format!(
                        "child grid Add requires lifecycle property {pid:?} to declare a default in one of its initial states"
                    ),
                );
            }
        }
        if child
            .property(collection.row_id_property.as_str())
            .is_none_or(|p| {
                !matches!(
                    &p.kind,
                    EffectiveKind::Base(PropertyType::Text {
                        format: None | Some(norn_ir::TextFormat::Uuid)
                    })
                ) || p.constraints.iter().any(|c| {
                    c.min_length.is_some_and(|m| m.0 > 36)
                        || c.max_length.is_some_and(|m| m.0 < 36)
                        || c.pattern.is_some()
                })
            })
        {
            self.error(
                &format!("{path}/component/collectionId"),
                "child grid row ID must admit generated UUIDs: text or UUID format, length including 36, and no additional pattern",
            );
        }
        if child
            .property(collection.ordering_key.as_str())
            .is_none_or(|p| {
                p.nullable || p.is_computed() || !matches!(property_type(p), Some(Type::Integer))
            })
        {
            self.error(
                &format!("{path}/component/orderingKey"),
                "owned collection ordering property must be a required stored integer on the child object",
            );
        }
    }

    pub(super) fn check_parent_property_field(
        &mut self,
        field: &WidgetFieldPresentation,
        form_id: &str,
        input_name: &str,
        property_id: &str,
        path: &str,
    ) {
        let Some(form) = self.forms.get(form_id).copied() else {
            self.error(
                &format!("{path}/target/formId"),
                "parent property target names an unknown form",
            );
            return;
        };
        if !matches!(self.action_for_form(form), Some(a) if matches!(
            a.root.effect_program.as_ref(),
            Some(ActionEffectProgram::MutateParentWithRows { parent_values_field, .. }) if parent_values_field == input_name
        )) {
            self.error(&format!("{path}/target/inputName"), "parent property must belong to the parent-values object of a parent-and-rows action");
        }
        if !form.input_names.iter().any(|n| n == input_name) {
            self.error(
                &format!("{path}/target/inputName"),
                "parent-values field is not included by its form",
            );
        }
        let Some(action) = self.action_for_form(form).cloned() else {
            self.error(
                &format!("{path}/target/formId"),
                "parent property form submit action is unavailable",
            );
            return;
        };
        let parent = self.parent_object(&action);
        let Some(prop) = parent
            .as_ref()
            .and_then(|o| o.property(property_id).cloned())
        else {
            self.error(
                &format!("{path}/target/propertyId"),
                "parent property does not exist on the action's pinned entity",
            );
            return;
        };
        let Some(ty) = property_type(&prop) else {
            self.error(
                &format!("{path}/target/propertyId"),
                "parent property type is unresolved",
            );
            return;
        };
        if !action
            .fields
            .get(input_name)
            .is_some_and(|(s, _)| matches!(s, Schema::Json))
        {
            self.error(
                &format!("{path}/target/propertyId"),
                "parent property must be written through the bounded JSON parent-values input",
            );
        }
        let lc_managed = parent
            .as_ref()
            .is_some_and(|o| o.lifecycle(property_id).is_some());
        let generated = parent.as_ref().is_some_and(|o| {
            o.keys.iter().any(|k| {
                k.naming_series.is_some()
                    && k.components.iter().any(|id| id.as_str() == property_id)
            })
        });
        if (prop.is_computed() || lc_managed || generated)
            && field.control != WidgetFieldControl::Display
        {
            self.error(&format!("{path}/control"), "computed or lifecycle-managed parent properties are read-only; generated parent properties are also read-only");
        }
        self.check_control_type(
            field.control,
            field.format,
            field.option_query_binding_id.as_deref(),
            &ty,
            path,
        );
        self.presented_form_inputs
            .insert((form_id.to_owned(), input_name.to_owned()));
    }

    pub(super) fn check_child_row_field(
        &mut self,
        field: &WidgetFieldPresentation,
        form_id: &str,
        collection_id: &str,
        property_id: &str,
        path: &str,
    ) {
        let Some(form) = self.forms.get(form_id).copied() else {
            self.error(
                &format!("{path}/target/formId"),
                "child-row property target names an unknown form",
            );
            return;
        };
        let Some(action) = self.action_for_form(form).cloned() else {
            self.error(
                &format!("{path}/target/formId"),
                "child-row property form submit action is unavailable",
            );
            return;
        };
        if child_grid_component(self.ux, form_id, collection_id).is_none() {
            self.error(
                &format!("{path}/target/collectionId"),
                "child-row property must be included by its matching child grid",
            );
            return;
        }
        let child = self.child_object(&action, collection_id);
        let Some(prop) = child
            .as_ref()
            .and_then(|o| o.property(property_id).cloned())
        else {
            self.error(
                &format!("{path}/target/propertyId"),
                "child-row property does not exist on the owned child entity",
            );
            return;
        };
        let Some(ty) = property_type(&prop) else {
            self.error(
                &format!("{path}/target/propertyId"),
                "child-row property type is unresolved",
            );
            return;
        };
        let Some(col) = self.parent_object(&action).and_then(|o| {
            o.owned_collections
                .iter()
                .find(|c| c.id.as_str() == collection_id)
                .cloned()
        }) else {
            self.error(
                &format!("{path}/target/collectionId"),
                "child-row property names an undeclared owned collection",
            );
            return;
        };
        let ro = property_id == col.row_id_property.as_str()
            || property_id == col.ordering_key.as_str()
            || prop.is_computed()
            || child
                .as_ref()
                .is_some_and(|o| o.lifecycle(property_id).is_some())
            || matches!(
                action.root.effect_program.as_ref(),
                Some(ActionEffectProgram::MutateParentWithRows { collections, .. })
                    if collections.iter().any(|d| d.id.as_str() == collection_id && d.derive.contains_key(&prop.id))
            );
        if ro && field.control != WidgetFieldControl::Display {
            self.error(&format!("{path}/control"), "row identity, ordering, computed, lifecycle-managed properties are read-only in a child grid; action-derived properties must also be display-only");
        }
        self.check_control_type(
            field.control,
            field.format,
            field.option_query_binding_id.as_deref(),
            &ty,
            path,
        );
    }
}

pub(super) fn child_grid_component<'a>(
    ux: &'a WidgetUx,
    form_id: &str,
    collection_id: &str,
) -> Option<&'a WidgetComponent> {
    fn find<'a>(n: &'a WidgetNode, fid: &str, cid: &str) -> Option<&'a WidgetComponent> {
        if matches!(&n.component, WidgetComponent::ChildGrid { form_id: f, collection_id: c, .. } if f == fid && c == cid)
        {
            return Some(&n.component);
        }
        n.children.iter().find_map(|ch| find(ch, fid, cid))
    }
    ux.pages
        .iter()
        .find_map(|p| find(&p.root, form_id, collection_id))
}

pub(super) fn widget_node_by_id<'a>(ux: &'a WidgetUx, node_id: &str) -> Option<&'a WidgetNode> {
    fn find<'a>(n: &'a WidgetNode, id: &str) -> Option<&'a WidgetNode> {
        if n.node_id == id {
            return Some(n);
        }
        n.children.iter().find_map(|ch| find(ch, id))
    }
    ux.pages.iter().find_map(|p| find(&p.root, node_id))
}
