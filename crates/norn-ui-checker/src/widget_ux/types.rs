//! Expression environments, property/value type conversion, and `ActionIR` schema helpers.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::schema::Schema;
use norn_expr::{EnvOptions, Type, ZenTypeEnv};
use norn_ir::{
    ArtifactKind, JsonValue, PropertyType, WidgetComponent, WidgetCondition,
    WidgetExpressionInputs, WidgetFieldTarget, WidgetFilterOperator, WidgetFilterValue,
    WidgetSelectionMode,
};

use norn_checker::entity_instance::{EffectiveKind, EffectiveProperty};

use super::child_grid::widget_node_by_id;
use super::{UxChecker, path_index};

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
        if let Some(binding_id) = &inputs.record_binding_id {
            valid &=
                self.add_record_input(binding_id, action_binding, path, &mut records, &mut input);
        }
        if let Some(form_id) = &inputs.draft_form_id {
            valid &=
                self.add_draft_form_input(form_id, action_binding, path, &mut records, &mut input);
        }
        if let Some(binding_id) = &inputs.selection_binding_id {
            valid &= self.add_selection_input(
                binding_id,
                action_binding,
                path,
                &mut records,
                &mut input,
            );
        }
        if let Some(page_id) = &inputs.context_page_id {
            valid &= self.add_context_page_input(page_id, path, &mut records, &mut input);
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
        let row_object = path_index(path, "/payload/ux/fields/")
            .and_then(|index| self.ux.fields.get(index))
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
                let matches_grid = matches!(
                    &grid.component,
                    WidgetComponent::ChildGrid {
                        form_id: grid_form,
                        collection_id: grid_collection,
                        field_ids,
                        ..
                    } if grid_form == form_id
                        && grid_collection == collection_id
                        && field_ids.contains(&field.field_id)
                );
                if !matches_grid {
                    return None;
                }
                let form = self.forms.get(form_id.as_str()).copied()?;
                let action = self.action_for_form(form)?;
                self.child_object(action, collection_id)
            });
        if let Some(row_object) = row_object {
            let name = self.unique_record_name();
            let row_fields = row_object
                .properties
                .iter()
                .filter(|property| !property.is_computed())
                .filter_map(|property| {
                    property_type(property).map(|type_| (property.id.as_str().to_owned(), type_))
                })
                .collect();
            records.insert(name.clone(), row_fields);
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
        binding_id: &str,
        action_binding: bool,
        path: &str,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
        input: &mut BTreeMap<String, Type>,
    ) -> bool {
        if !self.record_source_available_at(binding_id, path) {
            self.error(
                &format!("{path}/inputs/recordBindingId"),
                "record input requires a detail record, list row, or single-selection context",
            );
            return false;
        }
        let Some(record) =
            self.binding_record(binding_id, &format!("{path}/inputs/recordBindingId"))
        else {
            return false;
        };
        let name = self.unique_record_name();
        records.insert(name.clone(), record);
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
        if !self.draft_source_available_at(form_id, path) {
            self.error(
                &format!("{path}/inputs/draftFormId"),
                if action_binding {
                    "input.draft requires a matching form opener, submit, or form footer at every invocation"
                } else {
                    "input.draft must be available from the matching form at every use"
                },
            );
            return false;
        }
        let Some(form) = self.forms.get(form_id).copied() else {
            self.error(
                &format!("{path}/inputs/draftFormId"),
                "draft input names an unknown form",
            );
            return false;
        };
        let Some(binding) = self
            .action_bindings
            .get(form.submit_binding_id.as_str())
            .copied()
        else {
            self.error(
                &format!("{path}/inputs/draftFormId"),
                "draft form submit binding does not exist",
            );
            return false;
        };
        let Some(action) = self.actions.get(binding.binding_id.as_str()) else {
            self.error(
                &format!("{path}/inputs/draftFormId"),
                "draft form ActionIR schema is unavailable",
            );
            return false;
        };
        let fields = action
            .fields
            .iter()
            .filter(|(name, _)| form.input_names.contains(name))
            .map(|(name, (schema, required))| {
                let mut type_ = self.schema_type(schema, records);
                if !required {
                    type_ = type_.optional();
                }
                (name.clone(), type_)
            })
            .collect();
        let mut valid = true;
        if form
            .input_names
            .iter()
            .any(|name| !action.fields.contains_key(name))
        {
            self.error(
                &format!("{path}/inputs/draftFormId"),
                "draft form includes an input not declared by its ActionIR",
            );
            valid = false;
        }
        let name = self.unique_record_name();
        records.insert(name.clone(), fields);
        input.insert("draft".to_owned(), Type::Record(name));
        valid
    }

    fn add_selection_input(
        &self,
        binding_id: &str,
        action_binding: bool,
        path: &str,
        records: &mut BTreeMap<String, BTreeMap<String, Type>>,
        input: &mut BTreeMap<String, Type>,
    ) -> bool {
        if !self.selection_available_at(binding_id, path) {
            self.error(
                &format!("{path}/inputs/selectionBindingId"),
                if action_binding {
                    "input.selection must be available at every invocation; forms do not capture selection"
                } else {
                    "input.selection must be available from the same list at every invocation; forms do not capture selection"
                },
            );
            return false;
        }
        if !self.is_bounded_list_binding(binding_id) {
            self.error(
                &format!("{path}/inputs/selectionBindingId"),
                "selection input must be a bounded list or traversal binding",
            );
            return false;
        }
        if self
            .list_selections
            .get(binding_id)
            .is_none_or(|mode| *mode == WidgetSelectionMode::None)
        {
            self.error(
                &format!("{path}/inputs/selectionBindingId"),
                "selection input requires a list with single or multiple selection enabled",
            );
            return false;
        }
        let Some(record) =
            self.binding_record(binding_id, &format!("{path}/inputs/selectionBindingId"))
        else {
            return false;
        };
        let name = self.unique_record_name();
        records.insert(name.clone(), record);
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
        let mut valid =
            self.check_context_page_at(page_id, &format!("{path}/inputs/contextPageId"));
        if let Some(page) = self.pages.get(page_id).copied() {
            let name = self.unique_record_name();
            let fields = page
                .context_params
                .iter()
                .map(|param| {
                    (
                        param.param_id.clone(),
                        value_type(param.value_type, param.required),
                    )
                })
                .collect();
            records.insert(name.clone(), fields);
            input.insert("context".to_owned(), Type::Record(name));
        } else {
            self.error(
                &format!("{path}/inputs/contextPageId"),
                "context input names an unknown page",
            );
            valid = false;
        }
        valid
    }

    fn binding_record(&self, binding_id: &str, path: &str) -> Option<BTreeMap<String, Type>> {
        let Some(binding) = self.bindings.get(binding_id).copied() else {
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
                .map(|property| {
                    let name = property.id.as_str().to_owned();
                    let ty = property_type(property).unwrap_or(Type::Json);
                    (name, ty)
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
                for (name, schema) in properties {
                    let mut ty = self.schema_type(schema, records);
                    if !required.contains(name) {
                        ty = ty.optional();
                    }
                    fields.insert(name.clone(), ty);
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
                    .find(|param| param.param_id == *parameter_id)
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
                    self.error(path, "record-derived navigation value is not available in this list row or detail context");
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
            Type::enumeration(values.iter().map(|value| value.value.clone()))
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

pub(crate) fn value_type(value_type: norn_ir::WidgetValueType, required: bool) -> Type {
    let ty = match value_type {
        norn_ir::WidgetValueType::Text => Type::text(),
        norn_ir::WidgetValueType::Integer => Type::Integer,
        norn_ir::WidgetValueType::Number => Type::Number,
        norn_ir::WidgetValueType::Boolean => Type::Bool,
        norn_ir::WidgetValueType::Date => Type::Date,
        norn_ir::WidgetValueType::Timestamp => Type::Timestamp {
            timezone: norn_ir::TimezonePolicy::Utc,
        },
        norn_ir::WidgetValueType::Duration => Type::Duration,
        norn_ir::WidgetValueType::Json => Type::Json,
    };
    if required { ty } else { ty.optional() }
}

pub(super) fn types_compatible(source: &Type, expected: &Type) -> bool {
    if source == expected {
        return true;
    }
    match (source, expected) {
        (Type::Optional(source), Type::Optional(expected)) => types_compatible(source, expected),
        (source, Type::Optional(expected)) => types_compatible(source, expected),
        (Type::Integer | Type::Decimal { .. }, Type::Number)
        | (Type::Enum { .. }, Type::Text { .. }) => true,
        _ => false,
    }
}

pub(super) fn is_ordered_filter_operator(operator: WidgetFilterOperator) -> bool {
    matches!(
        operator,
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
        (Type::Optional(source), Schema::Nullable(expected)) => type_fits_schema(source, expected),
        (Type::Optional(_), _) | (Type::Json, Schema::Null) => false,
        (_, Schema::Nullable(expected)) => type_fits_schema(source, expected),
        (Type::Integer, Schema::Integer | Schema::Number)
        | (Type::Number | Type::Decimal { .. }, Schema::Number)
        | (Type::Bool, Schema::Boolean)
        | (
            Type::Text { .. } | Type::Enum { .. } | Type::Date | Type::Timestamp { .. },
            Schema::String(_),
        )
        | (Type::Json, Schema::Json) => true,
        (Type::List(item), Schema::Array(expected)) => type_fits_schema(item, expected),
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
                Ok(norn_ir::RuntimeValue::Number(number)) if number.to_i64().is_some()
            ) =>
        {
            Type::Integer
        }
        JsonValue::Number(_) => Type::Number,
        JsonValue::String(_) => Type::text(),
    }
}
