//! Values a field renderer must draw faithfully: a marked property's value may arrive
//! masked or withheld, and a decimal property's value is exact. A page that renders such a
//! property through a catalog component (the contract's renderer for that field type) needs that
//! component to declare it handles the value (`handles`); otherwise it might show a mask as data
//! or round a decimal through a binary float. The Norn renderer's native fields handle both by
//! their own contract. The server masks and withholds; this law only keeps the page honest.

use std::collections::BTreeSet;

use norn_checker::entity_instance::{EffectiveKind, EffectiveProperty};
use norn_ir::widget_ux::WidgetValueHandling;
use norn_ir::{
    ActionUiEffect, ArtifactKind, PropertyRef, PropertyType, WidgetComponent, WidgetFieldTarget,
    WidgetNode, WidgetValueType,
};

use super::{DeclaredCodes, UxChecker};

const EXACT_UNHANDLED: &str = "widget.binding.exact_value_unhandled";

/// The field type a property renders as, and whether its value is an exact decimal.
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

fn rendered_refs<'u>(
    node: &'u WidgetNode,
    pointer: &str,
    out: &mut Vec<(&'u PropertyRef, String)>,
) {
    match &node.component {
        WidgetComponent::List { fields, .. } => {
            for (index, field) in fields.iter().enumerate() {
                out.push((field, format!("{pointer}/component/fields/{index}")));
            }
        }
        WidgetComponent::Section { section } => {
            for (index, field) in section.fields.iter().enumerate() {
                out.push((field, format!("{pointer}/component/section/fields/{index}")));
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
    for (index, child) in node.children.iter().enumerate() {
        rendered_refs(child, &format!("{pointer}/children/{index}"), out);
    }
}

impl UxChecker<'_, '_, '_, '_> {
    /// The resolved property a reference names, without reporting: other passes report a bad one.
    fn property_of(&self, property: &PropertyRef) -> Option<&EffectiveProperty> {
        let binding = self.bindings.get(property.binding_id.as_str())?;
        let entity = self.find_visible_exact(
            self.owner,
            &binding.object.id,
            &binding.object.version,
            &ArtifactKind::Entity,
        )?;
        let object = self.catalog.object_type(&entity.artifact_id)?.ok()?;
        object.property(&property.property_id)
    }

    fn check_rendered_property(&self, found: &EffectiveProperty, property_id: &str, pointer: &str) {
        let Some((value_type, exact)) = rendered(found) else {
            return;
        };
        let Some(renderer) = self
            .ux
            .catalog
            .iter()
            .find(|entry| entry.rendering.renders == Some(value_type))
        else {
            return;
        };
        let entry = &renderer.entry_id;
        let marked = match norn_checker::path_markings([found]) {
            Ok(labels) => !labels.is_empty(),
            Err(problem) => {
                self.coded(
                    "verification.analysis.refused",
                    pointer,
                    format!("unable to resolve property markings: {problem:?}"),
                );
                return;
            }
        };
        if marked {
            self.law("marked_render", [pointer, property_id, entry.as_str()]);
        }
        if exact && !renderer.handles.contains(&WidgetValueHandling::Exact) {
            self.coded(
                EXACT_UNHANDLED,
                pointer,
                format!(
                    "property `{property_id}` is an exact decimal, but its renderer `{entry}` does not declare `handles: [\"exact\"]`"
                ),
            );
        }
    }

    /// Every rendered property reference whose value may be masked or is exact is drawn by a
    /// renderer that declares it handles that value.
    pub(super) fn check_value_handling(&self) {
        let mut refs = Vec::new();
        for (index, field) in self.ux.fields.iter().enumerate() {
            match &field.target {
                WidgetFieldTarget::Property { property } => {
                    refs.push((
                        property,
                        format!("/payload/ux/fields/{index}/target/property"),
                    ));
                }
                WidgetFieldTarget::FormInput {
                    initial: Some(property),
                    ..
                } => {
                    refs.push((
                        property,
                        format!("/payload/ux/fields/{index}/target/initial"),
                    ));
                }
                WidgetFieldTarget::FormInput { initial: None, .. } => {}
                WidgetFieldTarget::ParentProperty {
                    form_id,
                    property_id,
                    ..
                } => {
                    if let Some(form) = self.forms.get(form_id.as_str()).copied()
                        && let Some(action) = self.action_for_form(form)
                        && let Some(object) = self.parent_object(action)
                        && let Some(found) = object.property(property_id)
                    {
                        self.check_rendered_property(
                            found,
                            property_id,
                            &format!("/payload/ux/fields/{index}/target/propertyId"),
                        );
                    }
                }
                WidgetFieldTarget::ChildRowProperty {
                    form_id,
                    collection_id,
                    property_id,
                } => {
                    if let Some(form) = self.forms.get(form_id.as_str()).copied()
                        && let Some(action) = self.action_for_form(form)
                        && let Some(object) = self.child_object(action, collection_id)
                        && let Some(found) = object.property(property_id)
                    {
                        self.check_rendered_property(
                            found,
                            property_id,
                            &format!("/payload/ux/fields/{index}/target/propertyId"),
                        );
                    }
                }
            }
        }
        for (index, page) in self.ux.pages.iter().enumerate() {
            rendered_refs(
                &page.root,
                &format!("/payload/ux/pages/{index}/root"),
                &mut refs,
            );
        }
        for (property, pointer) in refs {
            let Some(found) = self.property_of(property) else {
                continue;
            };
            self.check_rendered_property(found, &property.property_id, &pointer);
        }
    }

    /// The error codes each parsed action binding's action declares.
    pub(super) fn declared_error_codes(&self) -> DeclaredCodes {
        self.actions
            .iter()
            .map(|(binding, parsed)| {
                let mut codes: BTreeSet<String> = parsed
                    .root
                    .effective_ui_effects()
                    .into_iter()
                    .filter_map(|effect| match effect {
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
}

fn v2_declared_refusal_codes(root: &norn_ir::ActionRoot) -> BTreeSet<String> {
    let mut codes = BTreeSet::new();
    let Some(v2) = root
        .extensions
        .as_ref()
        .and_then(|ext| ext.get("norn.v2/1.0.0"))
        .and_then(norn_ir::JsonValue::as_object)
    else {
        return codes;
    };
    if let Some(refusals) = v2.get("refusals").and_then(norn_ir::JsonValue::as_array) {
        for entry in refusals {
            if let Some(code) = entry.as_string().or_else(|| {
                entry
                    .as_object()
                    .and_then(|obj| obj.get("code"))
                    .and_then(norn_ir::JsonValue::as_string)
            }) {
                codes.insert(code.to_owned());
            }
        }
    }
    if let Some(action) = v2.get("action").and_then(norn_ir::JsonValue::as_object) {
        if let Some(refusals) = action
            .get("refusals")
            .and_then(norn_ir::JsonValue::as_array)
        {
            for entry in refusals {
                if let Some(code) = entry.as_string() {
                    codes.insert(code.to_owned());
                }
            }
        }
        if let Some(preconditions) = action
            .get("preconditions")
            .and_then(norn_ir::JsonValue::as_array)
        {
            for guard in preconditions {
                if let Some(code) = guard
                    .as_object()
                    .and_then(|obj| obj.get("refusal"))
                    .and_then(norn_ir::JsonValue::as_string)
                {
                    codes.insert(code.to_owned());
                }
            }
        }
    }
    codes
}

#[cfg(test)] #[rustfmt::skip] mod tests { #[test] fn v2_declared_refusal_codes_table() -> Result<(), Box<dyn std::error::Error>> { for (ext, want) in [(None, &[][..]), (Some(serde_json::json!({"norn.v2/1.0.0":{"refusals":[{"code":"acme.top"}],"action":{"refusals":["acme.act"],"preconditions":[{"refusal":"acme.pre"}]}}})), &["acme.act","acme.pre","acme.top"])] { let mut p = serde_json::json!({"actionId":"acme.a","scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"inputSchema":{"type":"object"},"outputSchema":{"type":"object"}}); if let Some(e) = ext { p["extensions"] = e; } assert_eq!(super::v2_declared_refusal_codes(&serde_json::from_value(p)?).into_iter().collect::<Vec<_>>(), want); } Ok(()) } }
