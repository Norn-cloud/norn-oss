//! Modeling-gap auto-detection lint rules (`NORN-GAP-001`..`NORN-GAP-003`), all warnings.
//!
//! - [`codes::UNATTACHED_STATE_ENUM`] (`NORN-GAP-001`): an object type or
//!   interface declares a state-like enum property (`status`, `state`,
//!   `*_status`, or `*_state`) with at least two values, yet neither the
//!   declaring type nor its inherited model attaches a lifecycle to it.
//! - [`codes::MISSING_UPPER_LIFECYCLE`] (`NORN-GAP-002`): a candidate object
//!   type links to a base/upper-ontology object type that carries a lifecycle,
//!   without extending it or declaring/inheriting any lifecycle of its own.
//! - [`codes::UNWIRED_LIFECYCLE_TRANSITION`] (`NORN-GAP-003`): when a
//!   candidate artifact set includes behavioral artifacts (`action` or `rule`),
//!   a declared manual lifecycle transition is not fired by any candidate
//!   action or rule.

use std::collections::BTreeSet;

use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactPayload, InterfaceDef,
    ObjectTypeDef, ObjectTypeName, PropertyType, TransitionMode,
};
use serde_json::Value;

use super::finding;
use super::model::{LintSet, Origin, Owned};
use crate::Diagnostic;

/// Diagnostic codes of the modeling-gap rules.
pub mod codes {
    /// A state-like enum property has no attached lifecycle state machine.
    pub const UNATTACHED_STATE_ENUM: &str = "ontology.lint.unattached_state_enum";
    /// An object type links to a stateful upper-ontology type without any lifecycle of its own.
    pub const MISSING_UPPER_LIFECYCLE: &str = "ontology.lint.missing_upper_lifecycle";
    /// A declared manual lifecycle transition is never fired by any candidate action or rule.
    pub const UNWIRED_LIFECYCLE_TRANSITION: &str = "ontology.lint.unwired_lifecycle_transition";
}

/// Run every modeling-gap rule over `set`.
pub(super) fn lint_gaps(set: &LintSet<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for owned in set.candidate_object_types() {
        check_unattached_state_enum_on_object(set, owned, &mut out);
    }
    for owned in set.interfaces.iter().filter(|owned| owned.is_candidate()) {
        check_unattached_state_enum_on_interface(set, owned, &mut out);
    }
    for owned in set.candidate_object_types() {
        check_missing_upper_lifecycle(set, owned, &mut out);
    }
    check_unwired_lifecycle_transitions(set, &mut out);
    out
}

fn is_state_property_name(id: &str) -> bool {
    id == "status" || id == "state" || id.ends_with("_status") || id.ends_with("_state")
}

fn is_multi_value_enum(set: &LintSet<'_>, property_type: &PropertyType) -> bool {
    match property_type {
        PropertyType::Enum { values } => values.len() >= 2,
        PropertyType::Ref { name, .. } => set
            .property_types
            .iter()
            .find(|owned| &owned.def.name == name)
            .is_some_and(|owned| matches!(&owned.def.property_type, PropertyType::Enum { values } if values.len() >= 2)),
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. } => false,
    }
}

fn lifecycle_properties_of_object<'a>(
    set: &'a LintSet<'_>,
    def: &'a ObjectTypeDef,
) -> BTreeSet<&'a str> {
    let mut props: BTreeSet<&str> = def
        .lifecycles
        .iter()
        .map(|lc| lc.property.as_str())
        .collect();
    if let Some(effective) = set.effective(&def.name) {
        props.extend(
            effective
                .lifecycles
                .iter()
                .map(|lc| lc.lifecycle.property.as_str()),
        );
    }
    for ancestor in set.ancestry(&def.name) {
        props.extend(
            ancestor
                .def
                .lifecycles
                .iter()
                .map(|lc| lc.property.as_str()),
        );
    }
    props
}

fn has_any_lifecycle(set: &LintSet<'_>, def: &ObjectTypeDef) -> bool {
    !lifecycle_properties_of_object(set, def).is_empty()
}

fn check_unattached_state_enum_on_object(
    set: &LintSet<'_>,
    owned: &Owned<'_, ObjectTypeDef>,
    out: &mut Vec<Diagnostic>,
) {
    let lifecycle_props = lifecycle_properties_of_object(set, &owned.def);
    for (index, property) in owned.def.properties.iter().enumerate() {
        let id = property.id.as_str();
        if !is_state_property_name(id) || lifecycle_props.contains(id) {
            continue;
        }
        if is_multi_value_enum(set, &property.property_type) {
            out.push(finding(
                codes::UNATTACHED_STATE_ENUM,
                format!(
                    "enum property {id:?} of {:?} looks like a state field but has no lifecycle state machine attached",
                    owned.def.name.as_str(),
                ),
                &owned.artifact.artifact_id,
                Some(owned.at(&format!("/properties/{index}/id"))),
            ));
        }
    }
}

fn check_unattached_state_enum_on_interface(
    set: &LintSet<'_>,
    owned: &Owned<'_, InterfaceDef>,
    out: &mut Vec<Diagnostic>,
) {
    let lifecycle_props: BTreeSet<&str> = owned
        .def
        .contract_owners(|name| {
            set.interfaces
                .iter()
                .find(|entry| &entry.def.name == name)
                .map(|entry| &entry.def)
        })
        .into_iter()
        .flat_map(|owner| owner.lifecycles.iter().map(|lc| lc.property.as_str()))
        .collect();
    for (index, property) in owned.def.properties.iter().enumerate() {
        let id = property.id.as_str();
        if !is_state_property_name(id) || lifecycle_props.contains(id) {
            continue;
        }
        if is_multi_value_enum(set, &property.property_type) {
            out.push(finding(
                codes::UNATTACHED_STATE_ENUM,
                format!(
                    "enum property {id:?} of {:?} looks like a state field but has no lifecycle state machine attached",
                    owned.def.name.as_str(),
                ),
                &owned.artifact.artifact_id,
                Some(owned.at(&format!("/properties/{index}/id"))),
            ));
        }
    }
}

fn check_missing_upper_lifecycle(
    set: &LintSet<'_>,
    owned: &Owned<'_, ObjectTypeDef>,
    out: &mut Vec<Diagnostic>,
) {
    if has_any_lifecycle(set, &owned.def) {
        return;
    }
    let ancestors: BTreeSet<&str> = set
        .ancestry(&owned.def.name)
        .into_iter()
        .map(|entry| entry.def.name.as_str())
        .collect();
    for (index, link) in owned.def.links.iter().enumerate() {
        if ancestors.contains(link.target.as_str()) {
            continue;
        }
        let Some(target) = set.object_type(&link.target) else {
            continue;
        };
        if target.origin != Origin::Base || !has_any_lifecycle(set, &target.def) {
            continue;
        }
        out.push(finding(
            codes::MISSING_UPPER_LIFECYCLE,
            format!(
                "object type {:?} links to stateful upper-ontology type {:?} via {:?}, but declares or inherits no lifecycle of its own",
                owned.def.name.as_str(),
                link.target.as_str(),
                link.id.as_str(),
            ),
            &owned.artifact.artifact_id,
            Some(owned.at(&format!("/links/{index}/target"))),
        ));
    }
}

#[derive(Default)]
struct WiredTransitions {
    has_behavior: bool,
    /// `(object_type, lifecycle_property, transition_id)` explicitly fired by an action or rule.
    fired: BTreeSet<(String, String, String)>,
    /// Transition ids referenced inside any candidate `Rule` artifact graph/payload.
    rule_mentions: BTreeSet<String>,
}

fn collect_wired_transitions(set: &LintSet<'_>) -> WiredTransitions {
    let mut wired = WiredTransitions::default();
    for artifact in set.candidates {
        match &artifact.payload {
            ArtifactPayload::Action(_) => {
                wired.has_behavior = true;
                if let Some(root) = decode_action(artifact) {
                    record_action_transitions(set, &root, &mut wired);
                }
            }
            ArtifactPayload::Rule(payload) => {
                wired.has_behavior = true;
                if let Ok(value) = serde_json::to_value(payload.to_json_value()) {
                    collect_rule_transition_strings(&value, &mut wired.rule_mentions);
                }
            }
            ArtifactPayload::Entity(_)
            | ArtifactPayload::Relation(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Widget(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::Policy(_)
            | ArtifactPayload::Derived(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::Mapping(_)
            | ArtifactPayload::Law(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Labels(_)
            | ArtifactPayload::Model(_) => {}
        }
    }
    wired
}

fn decode_action(artifact: &ArtifactEnvelope) -> Option<ActionRoot> {
    let ArtifactPayload::Action(payload) = &artifact.payload else {
        return None;
    };
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

fn record_action_transitions(set: &LintSet<'_>, root: &ActionRoot, wired: &mut WiredTransitions) {
    let Some(ActionEffectProgram::FireTransition {
        object_kind,
        lifecycle,
        transition,
        ..
    }) = &root.effect_program
    else {
        return;
    };
    let target = ObjectTypeName(object_kind.clone());
    wired.fired.insert((
        object_kind.clone(),
        lifecycle.as_str().to_owned(),
        transition.as_str().to_owned(),
    ));
    for ancestor in set.ancestry(&target) {
        wired.fired.insert((
            ancestor.def.name.as_str().to_owned(),
            lifecycle.as_str().to_owned(),
            transition.as_str().to_owned(),
        ));
    }
}

fn collect_rule_transition_strings(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            if !text.is_empty() && text.len() <= 128 {
                out.insert(text.clone());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_rule_transition_strings(item, out);
            }
        }
        Value::Object(map) => {
            for entry in map.values() {
                collect_rule_transition_strings(entry, out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn check_unwired_lifecycle_transitions(set: &LintSet<'_>, out: &mut Vec<Diagnostic>) {
    let wired = collect_wired_transitions(set);
    if !wired.has_behavior {
        return;
    }
    for owned in set.candidate_object_types() {
        for (lc_index, lifecycle) in owned.def.lifecycles.iter().enumerate() {
            for (tr_index, transition) in lifecycle.transitions.iter().enumerate() {
                if transition.trigger.is_some() || transition.mode == Some(TransitionMode::Fact) {
                    continue;
                }
                let is_wired = wired.fired.contains(&(
                    owned.def.name.as_str().to_owned(),
                    lifecycle.property.as_str().to_owned(),
                    transition.id.as_str().to_owned(),
                )) || wired.rule_mentions.contains(transition.id.as_str());
                if !is_wired {
                    out.push(finding(
                        codes::UNWIRED_LIFECYCLE_TRANSITION,
                        format!(
                            "lifecycle transition {:?} on {:?}.{:?} is not fired by any action or rule in this artifact set",
                            transition.id.as_str(),
                            owned.def.name.as_str(),
                            lifecycle.property.as_str(),
                        ),
                        &owned.artifact.artifact_id,
                        Some(owned.at(&format!(
                            "/lifecycles/{lc_index}/transitions/{tr_index}/id"
                        ))),
                    ));
                }
            }
        }
    }
}
