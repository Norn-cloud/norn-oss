//! Marked and exact-decimal field value handling plus declared action error codes.

use std::collections::BTreeSet;

use norn_checker::entity_instance::{EffectiveKind, EffectiveProperty};
use norn_ir::widget_ux::WidgetValueHandling;
use norn_ir::{
    ActionUiEffect, ArtifactKind, JsonValue, PropertyRef, PropertyType, WidgetComponent,
    WidgetEffectHandler, WidgetFieldTarget, WidgetNode, WidgetValueType,
};

use super::{DeclaredCodes, UxChecker};

const EXACT_UNHANDLED: &str = "widget.binding.exact_value_unhandled";

fn rendered(property: &EffectiveProperty) -> Option<(WidgetValueType, bool)> {
    Some(match &property.kind {
        EffectiveKind::Base(PropertyType::Text { .. } | PropertyType::Enum { .. }) => {
            (WidgetValueType::Text, false)
        }
        EffectiveKind::Base(PropertyType::Integer { .. }) => (WidgetValueType::Integer, false),
        EffectiveKind::Base(PropertyType::Decimal { .. } | PropertyType::DecimalBinding { .. }) => {
            (WidgetValueType::Number, true)
        }
        EffectiveKind::Base(PropertyType::Boolean {}) => (WidgetValueType::Boolean, false),
        EffectiveKind::Base(PropertyType::Timestamp { .. }) => (WidgetValueType::Timestamp, false),
        EffectiveKind::Base(PropertyType::Date {}) => (WidgetValueType::Date, false),
        EffectiveKind::Base(PropertyType::Duration {}) => (WidgetValueType::Duration, false),
        EffectiveKind::Base(
            PropertyType::Record { .. } | PropertyType::JsonExt { .. } | PropertyType::Ref { .. },
        )
        | EffectiveKind::Registry(_) => (WidgetValueType::Json, false),
        EffectiveKind::Unresolved => return None,
    })
}

fn handles_exact(handles: &[WidgetValueHandling]) -> bool {
    handles.contains(&WidgetValueHandling::Exact)
}

fn rendered_refs<'u>(node: &'u WidgetNode, ptr: &str, out: &mut Vec<(&'u PropertyRef, String)>) {
    match &node.component {
        WidgetComponent::List { fields, .. } => {
            for (i, f) in fields.iter().enumerate() {
                out.push((f, format!("{ptr}/component/fields/{i}")));
            }
        }
        WidgetComponent::Section { section } => {
            for (i, f) in section.fields.iter().enumerate() {
                out.push((f, format!("{ptr}/component/section/fields/{i}")));
            }
        }
        WidgetComponent::Detail { .. }
        | WidgetComponent::Dialog { .. }
        | WidgetComponent::Form { .. }
        | WidgetComponent::ChildGrid { .. }
        | WidgetComponent::Field { .. }
        | WidgetComponent::Action { .. }
        | WidgetComponent::Navigation { .. }
        | WidgetComponent::Catalog { .. }
        | WidgetComponent::Control { .. }
        | WidgetComponent::Composition { .. } => {}
    }
    for (i, child) in node.children.iter().enumerate() {
        rendered_refs(child, &format!("{ptr}/children/{i}"), out);
    }
}

impl UxChecker<'_, '_, '_, '_> {
    fn property_of(&self, property: &PropertyRef) -> Option<&EffectiveProperty> {
        let binding = self.bindings.get(property.binding_id.as_str())?;
        let entity = self.find_visible_exact(
            self.owner,
            &binding.object.id,
            &binding.object.version,
            &ArtifactKind::Entity,
        )?;
        self.catalog
            .object_type(&entity.artifact_id)?
            .ok()?
            .property(&property.property_id)
    }

    fn check_rendered_property(&self, found: &EffectiveProperty, prop_id: &str, ptr: &str) {
        let Some((vt, exact)) = rendered(found) else {
            return;
        };
        let Some(renderer) = self
            .ux
            .catalog
            .iter()
            .find(|e| e.rendering.renders == Some(vt))
        else {
            return;
        };
        let entry = &renderer.entry_id;
        match norn_checker::path_markings([found]) {
            Ok(labels) if !labels.is_empty() => {
                self.law("marked_render", [ptr, prop_id, entry.as_str()]);
            }
            Ok(_) => {}
            Err(problem) => {
                self.coded(
                    "verification.analysis.refused",
                    ptr,
                    format!("unable to resolve property markings: {problem:?}"),
                );
                return;
            }
        }
        if exact && !handles_exact(&renderer.handles) {
            self.coded(
                EXACT_UNHANDLED,
                ptr,
                format!(
                    "property `{prop_id}` is an exact decimal, but its renderer `{entry}` does not declare `handles: [\"exact\"]`"
                ),
            );
        }
    }

    pub(super) fn check_value_handling(&self) {
        let mut refs = Vec::new();
        for (i, field) in self.ux.fields.iter().enumerate() {
            match &field.target {
                WidgetFieldTarget::Property { property } => {
                    refs.push((property, format!("/payload/ux/fields/{i}/target/property")));
                }
                WidgetFieldTarget::FormInput {
                    initial: Some(property),
                    ..
                } => {
                    refs.push((property, format!("/payload/ux/fields/{i}/target/initial")));
                }
                WidgetFieldTarget::FormInput { initial: None, .. } => {}
                WidgetFieldTarget::ParentProperty {
                    form_id,
                    property_id,
                    ..
                } => {
                    if let Some(found) = self
                        .forms
                        .get(form_id.as_str())
                        .and_then(|f| self.action_for_form(f))
                        .and_then(|a| self.parent_object(a))
                        .and_then(|o| o.property(property_id).cloned())
                    {
                        self.check_rendered_property(
                            &found,
                            property_id,
                            &format!("/payload/ux/fields/{i}/target/propertyId"),
                        );
                    }
                }
                WidgetFieldTarget::ChildRowProperty {
                    form_id,
                    collection_id,
                    property_id,
                } => {
                    if let Some(found) = self
                        .forms
                        .get(form_id.as_str())
                        .and_then(|f| self.action_for_form(f))
                        .and_then(|a| self.child_object(a, collection_id))
                        .and_then(|o| o.property(property_id).cloned())
                    {
                        self.check_rendered_property(
                            &found,
                            property_id,
                            &format!("/payload/ux/fields/{i}/target/propertyId"),
                        );
                    }
                }
            }
        }
        for (i, page) in self.ux.pages.iter().enumerate() {
            rendered_refs(
                &page.root,
                &format!("/payload/ux/pages/{i}/root"),
                &mut refs,
            );
        }
        for (property, ptr) in refs {
            if let Some(found) = self.property_of(property) {
                self.check_rendered_property(found, &property.property_id, &ptr);
            }
        }
    }

    pub(super) fn declared_error_codes(&self) -> DeclaredCodes {
        self.actions
            .iter()
            .map(|(binding, parsed)| {
                let mut codes: BTreeSet<String> = parsed
                    .root
                    .effective_ui_effects()
                    .into_iter()
                    .filter_map(|e| match e {
                        ActionUiEffect::Error { code } => Some(code),
                        ActionUiEffect::External
                        | ActionUiEffect::Irreversible
                        | ActionUiEffect::Destructive
                        | ActionUiEffect::Money { .. }
                        | ActionUiEffect::Async
                        | ActionUiEffect::Idempotent
                        | ActionUiEffect::Result { .. } => None,
                    })
                    .collect();
                codes.extend(v2_declared_refusal_codes(&parsed.root));
                (binding.clone(), codes)
            })
            .collect()
    }
    pub(super) fn check_effect_handlers_at(
        &self,
        handlers: &[WidgetEffectHandler],
        path: &str,
        shell: bool,
        anchor: Option<&str>,
    ) {
        for (i, handler) in handlers.iter().enumerate() {
            let hp = format!("{path}/{i}");
            if shell
                && !matches!(
                    handler,
                    WidgetEffectHandler::ErrorBanner { .. }
                        | WidgetEffectHandler::ResultSurface { .. }
                )
            {
                self.error(
                    anchor.unwrap_or(&hp),
                    "UI law: shell handlers may handle only exact error and result codes",
                );
            }
            match handler {
                WidgetEffectHandler::ConfirmGuard { confirmation } => {
                    self.check_confirmation(
                        confirmation,
                        anchor.unwrap_or(&format!("{hp}/confirmation")),
                    );
                }
                WidgetEffectHandler::OutcomeSurface {
                    states,
                    currency_refs,
                } => {
                    if states.is_empty()
                        || states.iter().collect::<BTreeSet<_>>().len() != states.len()
                    {
                        self.error(
                            anchor.unwrap_or(&format!("{hp}/states")),
                            "UI law: outcome states must be nonempty and unique",
                        );
                    }
                    self.check_handler_refs(currency_refs, &format!("{hp}/currencyRefs"), anchor);
                }
                WidgetEffectHandler::ErrorBanner { codes }
                | WidgetEffectHandler::ResultSurface { codes } => {
                    if codes.is_empty() {
                        self.error(
                            anchor.unwrap_or(&format!("{hp}/codes")),
                            "UI law: code handlers must declare at least one exact code",
                        );
                    }
                    self.check_handler_refs(codes, &format!("{hp}/codes"), anchor);
                }
            }
        }
    }

    fn check_handler_refs(&self, refs: &[String], path: &str, anchor: Option<&str>) {
        let mut seen = BTreeSet::new();
        for (i, r) in refs.iter().enumerate() {
            if !valid_effect_ref(r) || !seen.insert(r) {
                self.error(
                    anchor.unwrap_or(&format!("{path}/{i}")),
                    "UI law: references must be exact, nonblank, unique, and contain no wildcard, whitespace, or control characters",
                );
            }
        }
    }
}

pub(super) fn valid_effect_ref(r: &str) -> bool {
    !r.is_empty()
        && !r
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '*' | '?'))
}

fn v2_declared_refusal_codes(root: &norn_ir::ActionRoot) -> BTreeSet<String> {
    let mut codes = BTreeSet::new();
    let Some(v2) = root
        .extensions
        .as_ref()
        .and_then(|e| e.get("norn.v2/1.0.0"))
        .and_then(JsonValue::as_object)
    else {
        return codes;
    };
    if let Some(arr) = v2.get("refusals").and_then(JsonValue::as_array) {
        for e in arr {
            if let Some(c) = e
                .as_string()
                .or_else(|| e.as_object()?.get("code")?.as_string())
            {
                codes.insert(c.to_owned());
            }
        }
    }
    if let Some(act) = v2.get("action").and_then(JsonValue::as_object) {
        if let Some(arr) = act.get("refusals").and_then(JsonValue::as_array) {
            codes.extend(
                arr.iter()
                    .filter_map(JsonValue::as_string)
                    .map(str::to_owned),
            );
        }
        if let Some(arr) = act.get("preconditions").and_then(JsonValue::as_array) {
            codes.extend(
                arr.iter()
                    .filter_map(|g| g.as_object()?.get("refusal")?.as_string())
                    .map(str::to_owned),
            );
        }
    }
    codes
}
