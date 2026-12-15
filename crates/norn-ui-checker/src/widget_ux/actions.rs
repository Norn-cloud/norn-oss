//! Action bindings, typed Core input mappings, placements, and confirmation strength checks.

use norn_expr::ZenTypeEnv;
use norn_expr::schema::Schema;
use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ActionEffectProgram, ArtifactKind, ArtifactPayload, WidgetActionConfirmation,
    WidgetActionLocation, WidgetActionPlacement, WidgetActionSeverity, WidgetConfirmationStrength,
    WidgetExpressionInputs, WidgetSelectionMode, WidgetUxActionBinding,
};

use super::types::schema_accepts_empty_array;
use super::{ParsedAction, UxChecker};

fn set_has_str(set: &std::collections::BTreeSet<String>, value: &str) -> bool {
    set.contains(value)
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_actions(&mut self) {
        for (i, binding) in self.ux.action_bindings.iter().enumerate() {
            let path = format!("/payload/ux/actionBindings/{i}");
            if binding.required_capability.trim().is_empty() {
                self.error(
                    &format!("{path}/requiredCapability"),
                    "required capability must not be blank",
                );
            }
            let Some(art) = self.resolve_ref(
                &binding.action.id,
                &binding.action.version,
                &ArtifactKind::Action,
                &format!("{path}/action"),
            ) else {
                continue;
            };
            let ArtifactPayload::Action(payload) = &art.payload else {
                continue;
            };
            let Some(root) = self.effect_action(
                self.owner,
                self.ux,
                &binding.binding_id,
                &format!("{path}/action"),
            ) else {
                continue;
            };
            let Some(raw) = payload.input_schema.as_value() else {
                self.error(
                    &format!("{path}/action"),
                    "ActionIR input schema is missing",
                );
                continue;
            };
            let schema = match Schema::parse_action(raw, "$.inputSchema") {
                Ok(s) => s,
                Err(e) => {
                    self.error(
                        &format!("{path}/action"),
                        format!("ActionIR input schema is invalid: {}", e.reason),
                    );
                    continue;
                }
            };
            let Some(fields) = schema.properties() else {
                self.error(
                    &format!("{path}/action"),
                    "ActionIR input schema must be a closed object",
                );
                continue;
            };
            let required = schema.required().cloned().unwrap_or_default();
            self.actions.insert(
                binding.binding_id.clone(),
                ParsedAction {
                    fields: fields
                        .iter()
                        .map(|(n, s)| (n.clone(), (s.clone(), set_has_str(&required, n))))
                        .collect(),
                    root,
                },
            );
        }
        for (i, binding) in self.ux.action_bindings.iter().enumerate() {
            let base = format!("/payload/ux/actionBindings/{i}");
            let env = self.expression_env(&binding.inputs, &base);
            if let Some(action) = self.actions.get(binding.binding_id.as_str()) {
                let path = format!("{base}/inputMapping");
                for (name, (schema, required)) in &action.fields {
                    if let Some(expr) = binding.input_mapping.get(name) {
                        self.check_mapped_expr(
                            expr,
                            (schema, *required, name),
                            binding,
                            action,
                            env.as_ref(),
                            &format!("{path}/{name}"),
                        );
                    }
                }
                for name in binding.input_mapping.keys() {
                    if !action.fields.contains_key(name) {
                        self.error(
                            &format!("{path}/{name}"),
                            "mapping names an input not declared by ActionIR",
                        );
                    }
                }
            }
        }
    }

    fn check_mapped_expr(
        &self,
        source: &CoreProgram,
        (schema, required, field_name): (&Schema, bool, &str),
        binding: &WidgetUxActionBinding,
        action: &ParsedAction,
        env: Option<&ZenTypeEnv>,
        path: &str,
    ) {
        let Some(env) = env else {
            return;
        };
        if self.is_parent_rows_draft_json(source, schema, required, binding, field_name, action) {
            if let Err(errs) = crate::ui_core::admit_ui_structure(source) {
                for e in errs {
                    self.error(path, format!("Core mapping failed admission: {e}"));
                }
            }
            return;
        }
        if crate::ui_core::is_empty_list(source) && schema_accepts_empty_array(schema) {
            if let Err(errs) = crate::ui_core::admit_ui_program(source, env) {
                for e in errs {
                    self.error(path, format!("Core mapping failed admission: {e}"));
                }
            }
            return;
        }
        match crate::ui_core::admit_ui_program(source, env) {
            Ok(_) => {
                let Some(result_ty) = crate::ui_core::result_core_type(source) else {
                    self.error(path, "Core mapping result binding is missing");
                    return;
                };
                let actual = if let CoreType::Option { inner } = result_ty
                    && !required
                    && self.is_optional_draft_member(source, &binding.inputs)
                {
                    inner.as_ref()
                } else {
                    result_ty
                };
                if let Err(e) = crate::ui_core::program_matches_schema(source, actual, schema, path)
                {
                    self.error(path, e);
                }
            }
            Err(errs) => {
                for e in errs {
                    self.error(path, format!("Core mapping has incompatible type: {e}"));
                }
            }
        }
    }

    fn is_parent_rows_draft_json(
        &self,
        source: &CoreProgram,
        schema: &Schema,
        required: bool,
        binding: &WidgetUxActionBinding,
        field_name: &str,
        action: &ParsedAction,
    ) -> bool {
        if !required || !matches!(schema, Schema::Json) {
            return false;
        }
        let Some(ActionEffectProgram::MutateParentWithRows {
            parent_values_field,
            row_ops_field,
            ..
        }) = action.root.effect_program.as_ref()
        else {
            return false;
        };
        (field_name == parent_values_field || field_name == row_ops_field)
            && binding.input_mapping.get(field_name) == Some(source)
            && crate::ui_core::direct_draft_member(source) == Some(field_name)
            && binding
                .inputs
                .draft_form_id
                .as_deref()
                .and_then(|fid| self.forms.get(fid))
                .is_some_and(|f| {
                    f.submit_binding_id == binding.binding_id
                        && f.input_names.iter().any(|n| n == field_name)
                })
    }

    fn is_optional_draft_member(
        &self,
        source: &CoreProgram,
        inputs: &WidgetExpressionInputs,
    ) -> bool {
        let Some(name) = crate::ui_core::direct_draft_member(source) else {
            return false;
        };
        let Some(form) = inputs
            .draft_form_id
            .as_deref()
            .and_then(|fid| self.forms.get(fid))
        else {
            return false;
        };
        form.input_names.iter().any(|n| n == name)
            && self
                .action_bindings
                .get(form.submit_binding_id.as_str())
                .and_then(|b| self.actions.get(b.binding_id.as_str()))
                .and_then(|a| a.fields.get(name))
                .is_some_and(|(_, req)| !req)
    }

    pub(super) fn check_placements(&mut self) {
        for (i, pl) in self.ux.action_placements.iter().enumerate() {
            let path = format!("/payload/ux/actionPlacements/{i}");
            self.check_generated_transition_condition(&pl.binding_id, &path);
            if pl.label.is_blank() {
                self.error(
                    &format!("{path}/label"),
                    "action placement label must contain nonblank localized text",
                );
            }
            let ab = self.action_bindings.get(pl.binding_id.as_str()).copied();
            if let Some(form_id) = &pl.form_id {
                self.check_placement_form_opener(pl, form_id, ab, &path);
            }
            if pl.group.as_ref().is_some_and(|g| g.trim().is_empty()) {
                self.error(&format!("{path}/group"), "action group must not be blank");
            }
            if !pl.selection_input_mapping.is_empty()
                && pl.location != WidgetActionLocation::Selection
            {
                self.error(
                    &format!("{path}/selectionInputMapping"),
                    "selection input mappings are only valid on selection placements",
                );
            }
            if !self.check_placement_selection_ctx(pl, ab, &path) {
                continue;
            }
            self.check_confirmation(&pl.confirmation, &format!("{path}/confirmation"));
            self.check_optional_condition(pl.enabled_when.as_ref(), &format!("{path}/enabledWhen"));
            if let Some(binding) = ab {
                self.check_placement_selection_mappings(pl, binding, &path);
            }
        }
        for id in self.placements.keys() {
            if !set_has_str(&self.referenced_placements, id) {
                self.error(
                    "/payload/ux/actionPlacements",
                    format!("placement {id:?} is not present in a page component tree"),
                );
            }
        }
    }

    fn check_placement_form_opener(
        &self,
        pl: &WidgetActionPlacement,
        form_id: &str,
        ab: Option<&WidgetUxActionBinding>,
        path: &str,
    ) {
        let pages = self.pages_at(path);
        if pages.is_empty()
            || self
                .rendered_forms
                .get(form_id)
                .is_none_or(|r| pages.iter().any(|p| p.is_none() || !r.contains(p)))
        {
            self.error(
                &format!("{path}/formId"),
                "form opener requires a matching Form node on every page where it is rendered",
            );
        }
        let Some(form) = self.forms.get(form_id) else {
            self.error(
                &format!("{path}/formId"),
                "action placement names an unknown form",
            );
            return;
        };
        if form.submit_binding_id != pl.binding_id {
            self.error(
                &format!("{path}/formId"),
                "a form-opening placement must use the form's submit action binding",
            );
        }
        if ab.and_then(|b| b.inputs.record_binding_id.as_deref()) != form.data_binding_id.as_deref()
        {
            self.error(
                &format!("{path}/formId"),
                "form opener record snapshot must match the form's declared data binding",
            );
        }
        if pl.confirmation.severity != WidgetActionSeverity::Safe
            || pl.confirmation.strength != WidgetConfirmationStrength::None
            || pl.confirmation.message.is_some()
            || pl.confirmation.phrase.is_some()
        {
            self.error(
                &format!("{path}/confirmation"),
                "a form-opening placement is a safe, unconfirmed opener; confirmation belongs to form submission",
            );
        }
        if pl.location == WidgetActionLocation::FormFooter {
            self.error(
                &format!("{path}/formId"),
                "form_footer placements are secondary actions and cannot open a form",
            );
        }
    }

    fn check_placement_selection_ctx(
        &self,
        pl: &WidgetActionPlacement,
        ab: Option<&WidgetUxActionBinding>,
        path: &str,
    ) -> bool {
        let sp = format!("{path}/selectionBindingId");
        if !matches!(
            pl.location,
            WidgetActionLocation::Row | WidgetActionLocation::Selection
        ) {
            if pl.selection_binding_id.is_some() || !pl.selection_input_mapping.is_empty() {
                self.error(
                    &sp,
                    "selection inputs are supported only on row or selection placements",
                );
            }
            return true;
        }
        let Some(sel) = pl.selection_binding_id.as_deref() else {
            self.error(&sp, "row and selection actions require a list binding");
            return false;
        };
        if !self.is_bounded_list_binding(sel) {
            self.error(
                &sp,
                "action selection source must be a bounded list or traversal binding",
            );
        }
        if pl.location == WidgetActionLocation::Selection
            && self
                .list_selections
                .get(sel)
                .is_none_or(|m| *m == WidgetSelectionMode::None)
        {
            self.error(
                &sp,
                "selection actions require a list with single or multiple selection enabled",
            );
        }
        if ab.is_some_and(|b| {
            b.inputs
                .record_binding_id
                .as_deref()
                .is_some_and(|r| r != sel)
        }) {
            let msg = if pl.location == WidgetActionLocation::Row {
                "row action input.record must name its containing list binding"
            } else {
                "selection action input.record must name its selected list binding"
            };
            self.error(&sp, msg);
        }
        if let Some(bid) = ab
            .and_then(|b| b.inputs.record_binding_id.as_deref())
            .filter(|bid| set_has_str(&self.list_row_contexts, bid))
        {
            let ok = bid == sel
                && (pl.location == WidgetActionLocation::Row
                    || (pl.location == WidgetActionLocation::Selection
                        && self.list_selections.get(sel) == Some(&WidgetSelectionMode::Single)));
            if !ok {
                self.error(
                    &sp,
                    "a list-row record input is available only to its row action or single-selection action",
                );
            }
        }
        if pl.location == WidgetActionLocation::Selection
            && ab.is_some_and(|b| {
                b.inputs
                    .selection_binding_id
                    .as_deref()
                    .is_some_and(|d| d != sel)
            })
        {
            self.error(
                &sp,
                "selection action input.selection must name the placement's list binding",
            );
        }
        if pl.location != WidgetActionLocation::Selection
            && ab.is_some_and(|b| b.inputs.selection_binding_id.is_some())
        {
            self.error(
                &sp,
                "input.selection is only available to a selection placement",
            );
        }
        true
    }

    fn check_placement_selection_mappings(
        &self,
        pl: &WidgetActionPlacement,
        binding: &WidgetUxActionBinding,
        path: &str,
    ) {
        let Some(action) = self.actions.get(pl.binding_id.as_str()) else {
            return;
        };
        let mut inputs = binding.inputs.clone();
        if pl.selection_binding_id.is_some() {
            inputs
                .selection_binding_id
                .clone_from(&pl.selection_binding_id);
        }
        let env = (!pl.selection_input_mapping.is_empty())
            .then(|| self.expression_env(&inputs, path))
            .flatten();
        let mut pl_binding = binding.clone();
        pl_binding.inputs = inputs;
        for (name, expr) in &pl.selection_input_mapping {
            let mp = format!("{path}/selectionInputMapping/{name}");
            if binding.input_mapping.contains_key(name) {
                self.error(
                    &mp,
                    "selection and action binding mappings must use disjoint input names",
                );
                continue;
            }
            if let Some((schema, req)) = action.fields.get(name) {
                self.check_mapped_expr(
                    expr,
                    (schema, *req, name),
                    &pl_binding,
                    action,
                    env.as_ref(),
                    &mp,
                );
            } else {
                self.error(
                    &mp,
                    "selection mapping names an input not declared by ActionIR",
                );
            }
        }
        if pl.form_id.is_none() {
            for (name, (_, req)) in &action.fields {
                if *req
                    && !binding.input_mapping.contains_key(name)
                    && !pl.selection_input_mapping.contains_key(name)
                {
                    self.error(
                        &format!("{path}/selectionInputMapping"),
                        format!(
                            "required ActionIR input {name:?} has no mapping for this placement"
                        ),
                    );
                }
            }
        }
    }

    pub(super) fn check_confirmation(&self, conf: &WidgetActionConfirmation, path: &str) {
        if conf
            .message
            .as_ref()
            .is_some_and(norn_ir::WidgetText::is_blank)
        {
            self.error(
                &format!("{path}/message"),
                "confirmation message values must not be blank",
            );
        }
        crate::ui_laws::confirmation(
            &mut self.law_facts.borrow_mut(),
            &format!("{path}/strength"),
            conf,
        );
        match (&conf.strength, &conf.phrase) {
            (WidgetConfirmationStrength::Typed, Some(p)) if !p.is_blank() => {}
            (WidgetConfirmationStrength::Typed, _) => self.error(
                &format!("{path}/phrase"),
                "typed confirmation requires nonblank localized confirmation text",
            ),
            (_, Some(_)) => self.error(
                &format!("{path}/phrase"),
                "confirmation phrase is only valid for typed confirmation",
            ),
            _ => {}
        }
    }
}

pub(super) fn direct_draft_mapping(binding: &WidgetUxActionBinding, input_name: &str) -> bool {
    binding
        .input_mapping
        .get(input_name)
        .is_some_and(|e| crate::ui_core::direct_draft_member(e) == Some(input_name))
}
