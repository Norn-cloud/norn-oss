//! Curated form contracts, version-conflict bindings, and parent-and-rows submission rules.

use std::collections::BTreeSet;

use norn_checker::entity_instance::EffectiveObjectType;
use norn_expr::Type;
use norn_expr::schema::Schema;
use norn_ir::{
    ActionEffectProgram, WidgetDataQuery, WidgetFieldControl, WidgetFieldTarget, WidgetForm,
    WidgetFormMode, WidgetUxActionBinding,
};

use super::actions::direct_draft_mapping;
use super::types::{property_type, type_fits_schema};
use super::{ParsedAction, UxChecker, has_initial_lifecycle_default};

fn vec_has(list: &[String], value: &str) -> bool {
    list.iter().any(|item| item == value)
}

fn is_detail_query(query: &WidgetDataQuery) -> bool {
    matches!(
        query,
        WidgetDataQuery::ObjectDetail { .. } | WidgetDataQuery::ObjectRuntimeDetail { .. }
    )
}

enum FormModeBinding<'a> {
    Invalid,
    Unbound,
    Bound(&'a str),
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn action_for_form(&self, form: &WidgetForm) -> Option<&ParsedAction> {
        let binding = self.action_bindings.get(form.submit_binding_id.as_str())?;
        self.actions.get(binding.binding_id.as_str())
    }

    pub(super) fn parent_object(&self, action: &ParsedAction) -> Option<EffectiveObjectType> {
        let ActionEffectProgram::MutateParentWithRows {
            entity_artifact_id, ..
        } = action.root.effect_program.as_ref()?
        else {
            return None;
        };
        self.catalog.object_type(entity_artifact_id)?.ok().cloned()
    }

    pub(super) fn child_object(
        &self,
        action: &ParsedAction,
        collection_id: &str,
    ) -> Option<EffectiveObjectType> {
        let parent = self.parent_object(action)?;
        let col = parent
            .owned_collections
            .iter()
            .find(|c| c.id.as_str() == collection_id)?;
        self.catalog
            .object_type_named(col.child_type.as_str())?
            .ok()
            .cloned()
    }

    pub(super) fn check_forms(&mut self) {
        for (i, form) in self.ux.forms.iter().enumerate() {
            self.check_one_form(form, &format!("/payload/ux/forms/{i}"));
        }
    }

    fn check_one_form(&mut self, form: &WidgetForm, path: &str) {
        self.check_generated_transition_condition(&form.submit_binding_id, path);
        if form.submit.label.is_blank() {
            self.error(
                &format!("{path}/submit/label"),
                "form submit label must contain nonblank localized text",
            );
        }
        self.check_confirmation(
            &form.submit.confirmation,
            &format!("{path}/submit/confirmation"),
        );
        let Some(binding) = self
            .action_bindings
            .get(form.submit_binding_id.as_str())
            .copied()
        else {
            self.error(
                &format!("{path}/submitBindingId"),
                "form submit action binding does not exist",
            );
            return;
        };
        let Some(action) = self.actions.get(binding.binding_id.as_str()).cloned() else {
            self.error(
                &format!("{path}/submitBindingId"),
                "form submit ActionIR schema could not be resolved",
            );
            return;
        };
        self.check_parent_rows_form(form, binding, &action, path);
        for (name, (_, req)) in &action.fields {
            if *req && !binding.input_mapping.contains_key(name) {
                self.error(
                    &format!("{path}/submitBindingId"),
                    format!("required submit input {name:?} has no action binding mapping"),
                );
            }
        }
        let form_binding = match self.check_form_mode_binding(form, path) {
            FormModeBinding::Invalid => return,
            FormModeBinding::Unbound => None,
            FormModeBinding::Bound(db) => Some(db),
        };
        let mut names = BTreeSet::new();
        for (ni, name) in form.input_names.iter().enumerate() {
            let np = format!("{path}/inputNames/{ni}");
            if name.trim().is_empty() || !names.insert(name.as_str()) {
                self.error(&np, "form input names must be nonblank and unique");
            }
            if !action.fields.contains_key(name) {
                self.error(
                    &np,
                    "form input name is not declared by its submit ActionIR",
                );
            }
            match binding.input_mapping.get(name) {
                Some(e) if crate::ui_core::direct_draft_member(e) != Some(name.as_str()) => {
                    self.error(
                        &np,
                        "form input must map directly from its matching input.draft member",
                    );
                }
                None => self.error(&np, "form input has no action input mapping"),
                Some(_) => {}
            }
        }
        let draft_id = binding.inputs.draft_form_id.as_deref();
        if (!form.input_names.is_empty() || draft_id.is_some())
            && draft_id != Some(form.form_id.as_str())
        {
            self.error(
                &format!("{path}/submitBindingId"),
                "submit action binding must explicitly declare this form as input.draft",
            );
        }
        if let Some(version) = &form.version_conflict_binding {
            self.check_version_conflict(form, version, form_binding, &action, binding, path);
        }
    }

    fn check_form_mode_binding<'a>(&self, form: &'a WidgetForm, path: &str) -> FormModeBinding<'a> {
        match form.mode {
            WidgetFormMode::Edit => {
                let Some(db) = form.data_binding_id.as_deref() else {
                    self.error(
                        &format!("{path}/dataBindingId"),
                        "edit form requires an object-detail binding",
                    );
                    return FormModeBinding::Invalid;
                };
                if !self
                    .bindings
                    .get(db)
                    .is_some_and(|d| is_detail_query(&d.query))
                {
                    self.error(
                        &format!("{path}/dataBindingId"),
                        "edit form must use an object-detail binding",
                    );
                }
                FormModeBinding::Bound(db)
            }
            WidgetFormMode::Create | WidgetFormMode::ActionInput => {
                if let Some(db) = form.data_binding_id.as_deref() {
                    if !self.record_source_available_for_form(form, db) {
                        self.error(&format!("{path}/dataBindingId"), "create and action_input form prefill requires a declared record or list-row source");
                    }
                    FormModeBinding::Bound(db)
                } else {
                    FormModeBinding::Unbound
                }
            }
        }
    }

    fn check_version_conflict(
        &mut self,
        form: &WidgetForm,
        version: &norn_ir::WidgetVersionConflictBinding,
        form_binding: Option<&str>,
        action: &ParsedAction,
        binding: &WidgetUxActionBinding,
        path: &str,
    ) {
        let vp = format!("{path}/versionConflictBinding");
        if form.mode != WidgetFormMode::Edit {
            self.error(
                &vp,
                "version conflict binding is only valid on an edit form",
            );
        }
        let Some(db) = form_binding else {
            return;
        };
        if version.property.binding_id != db {
            self.error(
                &format!("{vp}/property"),
                "version property must belong to the edited object binding",
            );
        }
        let Some(prop) = self.resolve_property(&version.property, &format!("{vp}/property")) else {
            return;
        };
        let pty = property_type(prop);
        if prop.nullable
            || prop.is_computed()
            || !pty
                .as_ref()
                .is_some_and(|t| matches!(t, Type::Integer | Type::Text { .. }))
        {
            self.error(
                &format!("{vp}/property"),
                "version property must be a required, stored integer or text property",
            );
        }
        let ip = format!("{vp}/inputName");
        if binding.inputs.record_binding_id.as_deref() != Some(db)
            || binding
                .input_mapping
                .get(&version.input_name)
                .is_none_or(|e| {
                    crate::ui_core::direct_input_path(e).as_deref()
                        != Some(&["record", version.property.property_id.as_str()][..])
                })
        {
            self.error(
                &ip,
                "version input must map directly from the matching edited record property",
            );
        }
        if !action.fields.contains_key(&version.input_name) {
            self.error(&ip, "version input is not declared by the submit ActionIR");
        } else if vec_has(&form.input_names, &version.input_name) {
            self.error(
                &ip,
                "version input is internal and must not be included as an editable form field",
            );
        } else if let Some((schema, req)) = action.fields.get(&version.input_name)
            && (!req || pty.as_ref().is_none_or(|t| !type_fits_schema(t, schema)))
        {
            self.error(
                &ip,
                "version input must be required and match the edited record's version type",
            );
        }
    }

    fn check_parent_rows_form(
        &mut self,
        form: &WidgetForm,
        binding: &WidgetUxActionBinding,
        action: &ParsedAction,
        path: &str,
    ) {
        let Some(ActionEffectProgram::MutateParentWithRows {
            object_id_field,
            entity_artifact_id,
            entity_artifact_version,
            parent_values_field,
            row_ops_field,
            parent_version_field,
            ..
        }) = action.root.effect_program.as_ref()
        else {
            return;
        };
        let sp = format!("{path}/submitBindingId");
        if !matches!(form.mode, WidgetFormMode::Create | WidgetFormMode::Edit) {
            self.error(
                &format!("{path}/mode"),
                "parent-and-rows submit requires a create or edit form",
            );
        }
        for name in [parent_values_field, row_ops_field] {
            if !vec_has(&form.input_names, name) {
                self.error(
                    &format!("{path}/inputNames"),
                    format!("parent-and-rows form must include action input {name:?}"),
                );
            }
        }
        if !direct_draft_mapping(binding, parent_values_field)
            || !direct_draft_mapping(binding, row_ops_field)
        {
            self.error(
                &sp,
                "parent values and row operations must map directly from their matching form draft members",
            );
        }
        if !action
            .fields
            .get(parent_values_field)
            .is_some_and(|(s, _)| matches!(s, Schema::Json))
        {
            self.error(
                &sp,
                "parent-values action input must use the bounded JSON leaf schema; the kernel validates its object shape",
            );
        }
        if !action
            .fields
            .get(row_ops_field)
            .is_some_and(|(s, _)| matches!(s, Schema::Json))
        {
            self.error(
                &sp,
                "row-operations action input must use the bounded JSON leaf schema; the kernel validates its operation array",
            );
        }
        match form.mode {
            WidgetFormMode::Edit => {
                if form.data_binding_id.as_deref() != binding.inputs.record_binding_id.as_deref()
                    || binding
                        .input_mapping
                        .get(object_id_field)
                        .is_none_or(|e| norn_ir::direct_input_column(e) != Some("recordKey"))
                    || binding
                        .input_mapping
                        .get(parent_version_field)
                        .is_none_or(|e| norn_ir::direct_input_column(e) != Some("recordVersion"))
                {
                    self.error(
                        &sp,
                        "edit submit must use its bound parent record key and authoritative record version",
                    );
                }
                let ok = form
                    .data_binding_id
                    .as_deref()
                    .and_then(|id| self.bindings.get(id))
                    .is_some_and(|pb| {
                        pb.object.id == *entity_artifact_id
                            && pb.object.version == *entity_artifact_version
                            && is_detail_query(&pb.query)
                    });
                if !ok {
                    self.error(
                        &format!("{path}/dataBindingId"),
                        "edit form must bind the exact parent entity detail whose version protects the mutation",
                    );
                }
            }
            WidgetFormMode::Create => {
                self.check_parent_rows_create(
                    form,
                    binding,
                    action,
                    (object_id_field, parent_values_field, parent_version_field),
                    &sp,
                );
            }
            WidgetFormMode::ActionInput => {}
        }
    }

    fn check_parent_rows_create(
        &self,
        form: &WidgetForm,
        binding: &WidgetUxActionBinding,
        action: &ParsedAction,
        (object_id_field, parent_values_field, parent_version_field): (&str, &str, &str),
        sp: &str,
    ) {
        let id_ok = binding.input_mapping.get(object_id_field).is_some_and(|e| {
            crate::ui_core::direct_draft_member(e).is_some_and(|name| {
                name.bytes().enumerate().all(|(idx, b)| {
                    b == b'_' || b.is_ascii_alphanumeric() && (idx > 0 || !b.is_ascii_digit())
                }) && vec_has(&form.input_names, name)
                    && self.ux.fields.iter().any(|f| {
                        matches!(&f.target, WidgetFieldTarget::FormInput { form_id, input_name, .. }
                            if form_id == &form.form_id && input_name == name)
                    })
            })
        });
        let ver_ok = binding.input_mapping.get(parent_version_field).is_some_and(|e| {
            matches!(crate::ui_core::const_literal(e), Some(norn_ir::v2::core::Literal::Text(v)) if v == "0")
        });
        if !id_ok || !ver_ok {
            self.error(
                sp,
                "create submit must use an explicit parent-id form input and parent version \"0\"",
            );
        }
        let Some(parent) = self.parent_object(action) else {
            self.error(sp, "create parent property coverage cannot be checked because the pinned parent entity is unavailable");
            return;
        };
        for lc in &parent.lifecycles {
            let pid = lc.lifecycle.property.as_str();
            if let Some(prop) = parent.property(pid)
                && !prop.nullable
                && !has_initial_lifecycle_default(prop, &lc.lifecycle.initial)
            {
                self.error(sp, format!("create form requires lifecycle property {pid:?} to declare a default in one of its initial states because the lifecycle field is read-only"));
            }
        }
        for prop in parent.properties.iter().filter(|p| {
            !p.nullable
                && !p.is_computed()
                && p.default().is_none()
                && parent.lifecycle(p.id.as_str()).is_none()
        }) {
            let presented = self.ux.fields.iter().any(|f| {
                matches!(&f.target, WidgetFieldTarget::ParentProperty { form_id, input_name, property_id }
                    if form_id == &form.form_id && input_name == parent_values_field && property_id == prop.id.as_str())
                    && BTreeSet::contains(&self.used_field_ids, &f.field_id)
                    && f.control != WidgetFieldControl::Display
                    && f.conditions.visible_when.is_none()
                    && f.conditions.read_only_when.is_none()
            });
            if !presented {
                self.error(sp, format!("create form must expose required parent property {:?} as an unconditional editable field or supply a declared default", prop.id.as_str()));
            }
        }
    }
}
