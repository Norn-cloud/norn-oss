//! Expression environments, property/value type conversion, and `ActionIR` schema helpers.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_instance::{EffectiveKind, EffectiveProperty};
use norn_expr::schema::Schema;
use norn_expr::{EnvOptions, Type, ZenTypeEnv};
use norn_ir::{
    ArtifactKind, JsonValue, PropertyType, WidgetComponent, WidgetCondition,
    WidgetExpressionInputs, WidgetFieldControl, WidgetFieldFormat, WidgetFieldTarget,
    WidgetFilterOperator, WidgetFilterValue, WidgetSelectionMode, WidgetValueType,
};

use super::child_grid::widget_node_by_id;
use super::{UxChecker, path_index};

fn vec_has_str(items: &[String], value: &str) -> bool {
    items.iter().any(|item| item == value)
}

fn set_has_str(set: &BTreeSet<String>, value: &str) -> bool {
    set.contains(value)
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_optional_condition(&self, condition: Option<&WidgetCondition>, path: &str) {
        if let Some(condition) = condition {
            self.check_condition(condition, path);
        }
    }

    pub(super) fn check_condition(&self, condition: &WidgetCondition, path: &str) {
        let Some(env) = self.expression_env(&condition.inputs, path) else {
            return;
        };
        if let Err(errors) =
            crate::ui_core::check_ui_program(&condition.expression, &env, &Type::Bool)
        {
            for error in errors {
                self.error(
                    path,
                    format!("widget condition must type-check to Boolean: {error}"),
                );
            }
        }
    }

    pub(super) fn expression_env(
        &self,
        inputs: &WidgetExpressionInputs,
        path: &str,
    ) -> Option<ZenTypeEnv> {
        let action_binding = path_index(path, "/payload/ux/actionBindings/").is_some();
        let mut valid = true;
        let mut records = BTreeMap::new();
        let mut input = BTreeMap::new();
        if let Some(grid_id) = &inputs.row_grid_id {
            valid &= self.add_row_grid_input(grid_id, path, &mut records, &mut input);
        }
        if let Some(bid) = &inputs.record_binding_id {
            valid &= self.add_record_input(bid, action_binding, path, &mut records, &mut input);
        }
        if let Some(fid) = &inputs.draft_form_id {
            valid &= self.add_draft_form_input(fid, action_binding, path, &mut records, &mut input);
        }
        if let Some(bid) = &inputs.selection_binding_id {
            valid &= self.add_selection_input(bid, action_binding, path, &mut records, &mut input);
        }
        if let Some(pid) = &inputs.context_page_id {
            valid &= self.add_context_page_input(pid, path, &mut records, &mut input);
        }
        match ZenTypeEnv::input_only_with_records(records, input, EnvOptions { max_link_depth: 0 })
        {
            Ok(env) if valid => Some(env),
            Ok(_) => None,
            Err(error) => {
                self.error(
                    path,
                    format!("could not construct explicit-input ZEN environment: {error}"),
                );
                None
            }
        }
    }

    fn add_row_grid_input(
        &self,
        grid_id: &str,
        path: &str,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
        input: &mut BTreeMap<String, Type>,
    ) -> bool {
        let row_obj = path_index(path, "/payload/ux/fields/")
            .and_then(|i| self.ux.fields.get(i))
            .and_then(|field| {
                let WidgetFieldTarget::ChildRowProperty {
                    form_id,
                    collection_id,
                    ..
                } = &field.target
                else {
                    return None;
                };
                let grid = widget_node_by_id(self.ux, grid_id)?;
                let ok = matches!(
                    &grid.component,
                    WidgetComponent::ChildGrid { form_id: gf, collection_id: gc, field_ids, .. }
                        if gf == form_id && gc == collection_id && vec_has_str(field_ids, &field.field_id)
                );
                if !ok {
                    return None;
                }
                let action = self.action_for_form(self.forms.get(form_id.as_str()).copied()?)?;
                self.child_object(action, collection_id)
            });
        if let Some(obj) = row_obj {
            let name = self.unique_record_name();
            let fields = obj
                .properties
                .iter()
                .filter(|p| !p.is_computed())
                .filter_map(|p| property_type(p).map(|t| (p.id.as_str().to_owned(), t)))
                .collect();
            records.insert(name.clone(), fields);
            input.insert("row".to_owned(), Type::Record(name));
            true
        } else {
            self.error(
                &format!("{path}/inputs/rowGridId"),
                "input.row is available only to a child-row field condition naming its exact enclosing ChildGrid",
            );
            false
        }
    }

    fn add_record_input(
        &self,
        bid: &str,
        action_binding: bool,
        path: &str,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
        input: &mut BTreeMap<String, Type>,
    ) -> bool {
        if !self.record_source_available_at(bid, path) {
            self.error(
                &format!("{path}/inputs/recordBindingId"),
                "record input requires a detail record, list row, or single-selection context",
            );
            return false;
        }
        let Some(rec) = self.binding_record(bid, &format!("{path}/inputs/recordBindingId")) else {
            return false;
        };
        let name = self.unique_record_name();
        records.insert(name.clone(), rec);
        input.insert("record".to_owned(), Type::Record(name));
        input.insert("recordKey".to_owned(), Type::text());
        if action_binding {
            input.insert("recordVersion".to_owned(), Type::text());
        }
        true
    }

    fn add_draft_form_input(
        &self,
        form_id: &str,
        action_binding: bool,
        path: &str,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
        input: &mut BTreeMap<String, Type>,
    ) -> bool {
        let p = format!("{path}/inputs/draftFormId");
        if !self.draft_source_available_at(form_id, path) {
            self.error(
                &p,
                if action_binding {
                    "input.draft requires a matching form opener, submit, or form footer at every invocation"
                } else {
                    "input.draft must be available from the matching form at every use"
                },
            );
            return false;
        }
        let Some(form) = self.forms.get(form_id).copied() else {
            self.error(&p, "draft input names an unknown form");
            return false;
        };
        let Some(binding) = self
            .action_bindings
            .get(form.submit_binding_id.as_str())
            .copied()
        else {
            self.error(&p, "draft form submit binding does not exist");
            return false;
        };
        let Some(action) = self.actions.get(binding.binding_id.as_str()) else {
            self.error(&p, "draft form ActionIR schema is unavailable");
            return false;
        };
        let fields = action
            .fields
            .iter()
            .filter(|(name, _)| vec_has_str(&form.input_names, name))
            .map(|(name, (schema, req))| {
                let ty = self.schema_type(schema, records);
                (name.clone(), if *req { ty } else { ty.optional() })
            })
            .collect();
        let valid = if form
            .input_names
            .iter()
            .any(|n| !action.fields.contains_key(n))
        {
            self.error(
                &p,
                "draft form includes an input not declared by its ActionIR",
            );
            false
        } else {
            true
        };
        let name = self.unique_record_name();
        records.insert(name.clone(), fields);
        input.insert("draft".to_owned(), Type::Record(name));
        valid
    }

    fn add_selection_input(
        &self,
        bid: &str,
        action_binding: bool,
        path: &str,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
        input: &mut BTreeMap<String, Type>,
    ) -> bool {
        let p = format!("{path}/inputs/selectionBindingId");
        if !self.selection_available_at(bid, path) {
            self.error(
                &p,
                if action_binding {
                    "input.selection must be available at every invocation; forms do not capture selection"
                } else {
                    "input.selection must be available from the same list at every invocation; forms do not capture selection"
                },
            );
            return false;
        }
        if !self.is_bounded_list_binding(bid) {
            self.error(
                &p,
                "selection input must be a bounded list or traversal binding",
            );
            return false;
        }
        if self
            .list_selections
            .get(bid)
            .is_none_or(|m| *m == WidgetSelectionMode::None)
        {
            self.error(
                &p,
                "selection input requires a list with single or multiple selection enabled",
            );
            return false;
        }
        let Some(rec) = self.binding_record(bid, &p) else {
            return false;
        };
        let name = self.unique_record_name();
        records.insert(name.clone(), rec);
        input.insert("selection".to_owned(), Type::Record(name).list());
        true
    }

    fn add_context_page_input(
        &self,
        page_id: &str,
        path: &str,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
        input: &mut BTreeMap<String, Type>,
    ) -> bool {
        let p = format!("{path}/inputs/contextPageId");
        let mut valid = self.check_context_page_at(page_id, &p);
        if let Some(page) = self.pages.get(page_id).copied() {
            let name = self.unique_record_name();
            let fields = page
                .context_params
                .iter()
                .map(|cp| (cp.param_id.clone(), value_type(cp.value_type, cp.required)))
                .collect();
            records.insert(name.clone(), fields);
            input.insert("context".to_owned(), Type::Record(name));
        } else {
            self.error(&p, "context input names an unknown page");
            valid = false;
        }
        valid
    }

    fn binding_record(&self, bid: &str, path: &str) -> Option<BTreeMap<String, Type>> {
        let Some(binding) = self.bindings.get(bid).copied() else {
            self.error(path, "expression input names an unknown data binding");
            return None;
        };
        let entity = self.resolve_ref(
            &binding.object.id,
            &binding.object.version,
            &ArtifactKind::Entity,
            path,
        )?;
        let Some(Ok(object)) = self.catalog.object_type(&entity.artifact_id) else {
            self.error(path, "expression input object type is unavailable");
            return None;
        };
        Some(
            object
                .properties
                .iter()
                .map(|p| {
                    (
                        p.id.as_str().to_owned(),
                        property_type(p).unwrap_or(Type::Json),
                    )
                })
                .collect(),
        )
    }

    pub(super) fn schema_type(
        &self,
        schema: &Schema,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
    ) -> Type {
        match schema {
            Schema::Object {
                properties,
                required,
            } => {
                let mut fields = BTreeMap::new();
                for (name, sub) in properties {
                    let ty = self.schema_type(sub, records);
                    fields.insert(
                        name.clone(),
                        if set_has_str(required, name) {
                            ty
                        } else {
                            ty.optional()
                        },
                    );
                }
                let name = self.unique_record_name();
                records.insert(name.clone(), fields);
                Type::Record(name)
            }
            Schema::Array(items) => self.schema_type(items, records).list(),
            Schema::String(None) => Type::text(),
            Schema::String(Some(values)) => Type::enumeration(values.iter().cloned()),
            Schema::Integer => Type::Integer,
            Schema::Number => Type::Number,
            Schema::Decimal(ty) => ty.clone(),
            Schema::Boolean => Type::Bool,
            Schema::Null | Schema::Json => Type::Json,
            Schema::Nullable(inner) => self.schema_type(inner, records).optional(),
        }
    }

    fn unique_record_name(&self) -> String {
        let next = self.next_record.get().saturating_add(1);
        self.next_record.set(next);
        format!("norn:WidgetUx:{next}")
    }

    pub(super) fn filter_value_type(
        &self,
        value: &WidgetFilterValue,
        record_contexts: &BTreeSet<String>,
        path: &str,
    ) -> Option<Type> {
        match value {
            WidgetFilterValue::Literal { value } => Some(json_value_type(value)),
            WidgetFilterValue::ContextParameter {
                page_id,
                parameter_id,
            } => {
                self.check_context_page_at(page_id, path);
                let Some(page) = self.pages.get(page_id.as_str()) else {
                    self.error(path, "context value names an unknown page");
                    return None;
                };
                let Some(param) = page
                    .context_params
                    .iter()
                    .find(|p| p.param_id == *parameter_id)
                else {
                    self.error(path, "context value names an unknown page parameter");
                    return None;
                };
                Some(value_type(param.value_type, param.required))
            }
            WidgetFilterValue::Record { property } if property.property_id == "$key" => {
                if !record_contexts.contains(&property.binding_id) {
                    self.error(
                        path,
                        "runtime-key navigation value is not available in this list row, detail, or single-selection context",
                    );
                    return None;
                }
                if !self.bindings.contains_key(property.binding_id.as_str()) {
                    self.error(path, "runtime-key value names an unknown data binding");
                    return None;
                }
                Some(Type::text())
            }
            WidgetFilterValue::Record { property } => {
                if !record_contexts.contains(&property.binding_id) {
                    self.error(
                        path,
                        "record-derived navigation value is not available in this list row or detail context",
                    );
                    return None;
                }
                self.resolve_property(property, path)
                    .and_then(property_type)
            }
        }
    }
}

pub(super) fn property_type(property: &EffectiveProperty) -> Option<Type> {
    let ty = match &property.kind {
        EffectiveKind::Base(PropertyType::Text { format }) => Type::Text { format: *format },
        EffectiveKind::Base(PropertyType::Integer { .. }) => Type::Integer,
        EffectiveKind::Base(PropertyType::Decimal {
            scale,
            unit,
            rounding,
            currency_source,
            per_unit,
            ..
        }) => Type::Decimal {
            scale: scale.0,
            unit: unit.clone(),
            rounding: norn_ir::Rounding::effective(*rounding),
            currency_source: currency_source.clone(),
            per_unit: per_unit.clone(),
        },
        EffectiveKind::Base(PropertyType::Boolean {}) => Type::Bool,
        EffectiveKind::Base(PropertyType::Timestamp { timezone }) => Type::Timestamp {
            timezone: *timezone,
        },
        EffectiveKind::Base(PropertyType::Date {}) => Type::Date,
        EffectiveKind::Base(PropertyType::Duration {}) => Type::Duration,
        EffectiveKind::Base(PropertyType::Enum { values }) => {
            Type::enumeration(values.iter().map(|v| v.value.clone()))
        }
        EffectiveKind::Base(
            PropertyType::Record { .. } | PropertyType::JsonExt { .. } | PropertyType::Ref { .. },
        )
        | EffectiveKind::Registry(_) => Type::Json,
        EffectiveKind::Base(PropertyType::DecimalBinding { .. }) | EffectiveKind::Unresolved => {
            return None;
        }
    };
    Some(if property.nullable { ty.optional() } else { ty })
}

pub(crate) fn value_type(vt: WidgetValueType, required: bool) -> Type {
    let ty = match vt {
        WidgetValueType::Text => Type::text(),
        WidgetValueType::Integer => Type::Integer,
        WidgetValueType::Number => Type::Number,
        WidgetValueType::Boolean => Type::Bool,
        WidgetValueType::Date => Type::Date,
        WidgetValueType::Timestamp => Type::Timestamp {
            timezone: norn_ir::TimezonePolicy::Utc,
        },
        WidgetValueType::Duration => Type::Duration,
        WidgetValueType::Json => Type::Json,
    };
    if required { ty } else { ty.optional() }
}

pub(super) fn types_compatible(source: &Type, expected: &Type) -> bool {
    if source == expected {
        return true;
    }
    match (source, expected) {
        (Type::Optional(s), Type::Optional(e)) => types_compatible(s, e),
        (s, Type::Optional(e)) => types_compatible(s, e),
        (Type::Integer | Type::Decimal { .. }, Type::Number)
        | (Type::Enum { .. }, Type::Text { .. }) => true,
        _ => false,
    }
}

pub(super) fn is_ordered_filter_operator(op: WidgetFilterOperator) -> bool {
    matches!(
        op,
        WidgetFilterOperator::Lt
            | WidgetFilterOperator::Lte
            | WidgetFilterOperator::Gt
            | WidgetFilterOperator::Gte
    )
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "The foreign non-exhaustive enum requires a catch-all; unknown variants retain the existing fallback"
)]
pub(super) fn is_orderable_type(ty: &Type) -> bool {
    match ty {
        Type::Optional(inner) => is_orderable_type(inner),
        Type::Text { .. }
        | Type::Enum { .. }
        | Type::Integer
        | Type::Number
        | Type::Decimal { .. }
        | Type::Date
        | Type::Timestamp { .. } => true,
        _ => false,
    }
}

pub(super) fn type_fits_schema(source: &Type, schema: &Schema) -> bool {
    match (source, schema) {
        (Type::Optional(s), Schema::Nullable(e)) => type_fits_schema(s, e),
        (Type::Optional(_), _) | (Type::Json, Schema::Null) => false,
        (_, Schema::Nullable(e)) => type_fits_schema(source, e),
        (Type::Integer, Schema::Integer | Schema::Number)
        | (Type::Number | Type::Decimal { .. }, Schema::Number)
        | (Type::Bool, Schema::Boolean)
        | (
            Type::Text { .. } | Type::Enum { .. } | Type::Date | Type::Timestamp { .. },
            Schema::String(_),
        )
        | (Type::Json, Schema::Json) => true,
        (Type::List(item), Schema::Array(e)) => type_fits_schema(item, e),
        _ => false,
    }
}

pub(super) fn schema_accepts_empty_array(schema: &Schema) -> bool {
    match schema {
        Schema::Array(_) | Schema::Json => true,
        Schema::Nullable(inner) => schema_accepts_empty_array(inner),
        Schema::Object { .. }
        | Schema::String(_)
        | Schema::Integer
        | Schema::Number
        | Schema::Decimal(_)
        | Schema::Boolean
        | Schema::Null => false,
    }
}

pub(super) fn json_value_type(value: &JsonValue) -> Type {
    match value {
        JsonValue::Null | JsonValue::Array(_) | JsonValue::Object(_) => Type::Json,
        JsonValue::Bool(_) => Type::Bool,
        JsonValue::Number(_)
            if matches!(
                norn_ir::RuntimeValue::from_ir(value),
                Ok(norn_ir::RuntimeValue::Number(n)) if n.to_i64().is_some()
            ) =>
        {
            Type::Integer
        }
        JsonValue::Number(_) => Type::Number,
        JsonValue::String(_) => Type::text(),
    }
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_control_type(
        &mut self,
        control: WidgetFieldControl,
        format: Option<WidgetFieldFormat>,
        option_binding: Option<&str>,
        value_type: &Type,
        path: &str,
    ) {
        let opt = option_binding.and_then(|id| self.option_binding_key_type(id, path));
        self.check_control_type_with_option_type(control, format, opt.as_ref(), value_type, path);
    }

    pub(super) fn check_control_type_with_option_type(
        &self,
        control: WidgetFieldControl,
        format: Option<WidgetFieldFormat>,
        option_key: Option<&Type>,
        value_type: &Type,
        path: &str,
    ) {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "The foreign non-exhaustive enum requires a catch-all; unknown variants retain the existing fallback"
        )]
        let vt = match value_type {
            Type::Optional(inner) => inner.as_ref(),
            other => other,
        };
        let textual = matches!(vt, Type::Text { .. } | Type::Enum { .. });
        let numeric = matches!(vt, Type::Integer | Type::Number | Type::Decimal { .. });
        let (date, dt, boolean) = (
            matches!(vt, Type::Date),
            matches!(vt, Type::Timestamp { .. }),
            matches!(vt, Type::Bool),
        );
        let key_ok = |k: &Type| types_compatible(k, vt) && types_compatible(vt, k);
        let valid = match control {
            WidgetFieldControl::Text | WidgetFieldControl::TextArea => textual,
            WidgetFieldControl::Number => numeric,
            WidgetFieldControl::Date => date,
            WidgetFieldControl::DateTime => dt,
            WidgetFieldControl::Checkbox => boolean,
            WidgetFieldControl::Select => {
                option_key.map_or_else(|| matches!(vt, Type::Enum { .. }), key_ok)
            }
            WidgetFieldControl::Link => option_key.is_some_and(key_ok),
            WidgetFieldControl::Display => true,
        };
        if !valid {
            self.error(
                &format!("{path}/control"),
                "field control is incompatible with the resolved property type or missing its option query",
            );
        }
        if let Some(fmt) = format {
            let ok = match fmt {
                WidgetFieldFormat::Text => textual,
                WidgetFieldFormat::Integer => matches!(vt, Type::Integer),
                WidgetFieldFormat::Decimal
                | WidgetFieldFormat::Currency
                | WidgetFieldFormat::Percent => numeric,
                WidgetFieldFormat::Date => date,
                WidgetFieldFormat::DateTime => dt,
                WidgetFieldFormat::Boolean => boolean,
                WidgetFieldFormat::MetricBuckets => {
                    control == WidgetFieldControl::Display && matches!(vt, Type::Json)
                }
            };
            if !ok {
                self.error(
                    &format!("{path}/format"),
                    "field format hint is incompatible with the property type",
                );
            }
        }
    }

    pub(super) fn schema_control_type(&self, schema: &Schema) -> Type {
        let mut records = BTreeMap::new();
        self.schema_type(schema, &mut records)
    }

    pub(super) fn option_binding_key_type(&self, bid: &str, path: &str) -> Option<Type> {
        let p = format!("{path}/optionQueryBindingId");
        if !self.is_bounded_list_binding(bid) {
            self.error(
                &p,
                "option query must be a bounded list or traversal binding",
            );
            return None;
        }
        let binding = self.bindings.get(bid).copied()?;
        let art = self.resolve_ref(
            &binding.object.id,
            &binding.object.version,
            &ArtifactKind::Entity,
            &format!("{p}/object"),
        )?;
        let Some(Ok(obj)) = self.catalog.object_type(&art.artifact_id) else {
            self.error(&p, "option binding entity type is unavailable");
            return None;
        };
        let [key] = obj.keys.as_slice() else {
            self.error(
                &p,
                "option binding requires exactly one single-property identity key",
            );
            return None;
        };
        let [pid] = key.components.as_slice() else {
            self.error(
                &p,
                "option binding requires exactly one single-property identity key",
            );
            return None;
        };
        let Some(prop) = obj.property(pid.as_str()) else {
            self.error(
                &p,
                "option identity property does not resolve on its entity",
            );
            return None;
        };
        property_type(prop)
    }
}
