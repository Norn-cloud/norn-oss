//! Modeling-gap auto-detection lint rules (`NORN-GAP-001`..`NORN-GAP-003`), all warnings.
//!
//! - [`codes::UNATTACHED_STATE_ENUM`] (`NORN-GAP-001`): an object type or
//!   interface declares a state-like enum property (`status`, `state`,
//!   `*_status`, or `*_state`) with at least two values, yet neither the
//!   declaring type nor its inherited model attaches a lifecycle to it.
//!   Immutable object types are exempt.
//! - [`codes::MISSING_UPPER_LIFECYCLE`] (`NORN-GAP-002`): a candidate object
//!   type links to a base/upper-ontology object type that carries a lifecycle,
//!   without extending it or declaring/inheriting any lifecycle of its own.
//! - [`codes::UNWIRED_LIFECYCLE_TRANSITION`] (`NORN-GAP-003`): when a
//!   candidate artifact set includes behavioral artifacts (`action` or `rule`),
//!   a declared manual lifecycle transition is not fired by any candidate
//!   action or rule. A `norn.v2/1.0.0` action fires every transition into the
//!   state it writes to the lifecycle property (any transition of it when the
//!   written value is not a constant state).

use std::collections::BTreeSet;

use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactPayload, FactChangeOp, InterfaceDef,
    ObjectTypeDef, ObjectTypeName, PropertyType, TransitionMode,
};

use super::finding;
use super::model::{LintSet, Origin, Owned};
use crate::Diagnostic;
use crate::lifecycle_writes::{FactSchema, fact_decisions};

/// Diagnostic codes of the modeling-gap rules.
pub mod codes {
    /// A state-like enum property has no attached lifecycle state machine.
    pub const UNATTACHED_STATE_ENUM: &str = "ontology.lint.unattached_state_enum";
    /// An object type links to a stateful upper-ontology type without any lifecycle of its own.
    pub const MISSING_UPPER_LIFECYCLE: &str = "ontology.lint.missing_upper_lifecycle";
    /// A declared manual lifecycle transition is never fired by any candidate action or rule.
    pub const UNWIRED_LIFECYCLE_TRANSITION: &str = "ontology.lint.unwired_lifecycle_transition";
    /// A law embeds a non-trivial numeric literal outside `{0, 1, -1, 100}`.
    pub const LAW_MAGIC_CONSTANT: &str = "ontology.lint.law_magic_constant";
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
    check_law_magic_constants(set, &mut out);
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
    if owned.def.immutable {
        return;
    }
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
                record_v2_transitions(set, artifact, &mut wired);
            }
            ArtifactPayload::Rule(_) => {
                wired.has_behavior = true;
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
    for (artifact, output) in fact_decisions(set.candidates.iter()) {
        if let Some(emitted) = crate::lifecycle_writes::rule_emitted_transitions(artifact) {
            for (type_name, lifecycle, transition) in emitted {
                record_fired_transition(set, &type_name, &lifecycle, &transition, &mut wired);
            }
        } else if let Some(schema) = FactSchema::of(&output)
            && schema.ops().contains(&FactChangeOp::Transition)
        {
            for type_name in schema.values("objectType").unwrap_or_default() {
                for lifecycle in schema.values("lifecycle").unwrap_or_default() {
                    for transition in schema.values("transition").unwrap_or_default() {
                        record_fired_transition(set, type_name, lifecycle, transition, &mut wired);
                    }
                }
            }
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
    record_fired_transition(
        set,
        object_kind,
        lifecycle.as_str(),
        transition.as_str(),
        wired,
    );
}

/// Record the transitions a `norn.v2/1.0.0` action fires by writing a lifecycle property.
fn record_v2_transitions(
    set: &LintSet<'_>,
    artifact: &ArtifactEnvelope,
    wired: &mut WiredTransitions,
) {
    let Ok(payload) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return;
    };
    let writes = payload
        .pointer("/extensions/norn.v2~11.0.0/action/writes")
        .and_then(serde_json::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for write in writes {
        let field = |name: &str| write.get(name).and_then(serde_json::Value::as_str);
        let (Some(object_type), Some(property)) = (field("objectType"), field("property")) else {
            continue;
        };
        let state = write.pointer("/rule/program").and_then(written_state);
        let Some(owned) = set.object_type(&ObjectTypeName(object_type.to_owned())) else {
            continue;
        };
        for lifecycle in owned
            .def
            .lifecycles
            .iter()
            .filter(|lc| lc.property.as_str() == property)
        {
            for transition in &lifecycle.transitions {
                if state.is_none_or(|state| transition.to == state) {
                    record_fired_transition(
                        set,
                        object_type,
                        property,
                        transition.id.as_str(),
                        wired,
                    );
                }
            }
        }
    }
}

/// The enum state a core program returns as a constant, if it does.
fn written_state(program: &serde_json::Value) -> Option<&str> {
    fn text<'v>(value: &'v serde_json::Value, pointer: &str) -> Option<&'v str> {
        value.pointer(pointer)?.as_str()
    }
    let result = integral(program.pointer("/body/result")?)?;
    let bound = program
        .pointer("/body/lets")?
        .as_array()?
        .iter()
        .find(|binding| binding.get("id").and_then(integral) == Some(result))?;
    if text(bound, "/op/kind")? != "const" || text(bound, "/op/value/kind")? != "enum" {
        return None;
    }
    text(bound, "/op/value/value")
}

/// A JSON integer, or a finite non-negative integral binary64 number as
/// envelope payloads hold them, as a `u64`; `None` past `u64::MAX`.
fn integral(value: &serde_json::Value) -> Option<u64> {
    if let Some(exact) = value.as_u64() {
        return Some(exact);
    }
    let float = value.as_f64()?;
    (float.is_finite() && float >= 0.0 && float.fract() == 0.0)
        .then(|| format!("{float:.0}").parse().ok())
        .flatten()
}

fn record_fired_transition(
    set: &LintSet<'_>,
    object_kind: &str,
    lifecycle: &str,
    transition: &str,
    wired: &mut WiredTransitions,
) {
    let target = ObjectTypeName(object_kind.to_owned());
    wired.fired.insert((
        object_kind.to_owned(),
        lifecycle.to_owned(),
        transition.to_owned(),
    ));
    for ancestor in set.ancestry(&target) {
        wired.fired.insert((
            ancestor.def.name.as_str().to_owned(),
            lifecycle.to_owned(),
            transition.to_owned(),
        ));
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
                ));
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

fn check_law_magic_constants(set: &LintSet<'_>, out: &mut Vec<Diagnostic>) {
    for artifact in set.candidates {
        if !matches!(artifact.payload, ArtifactPayload::Law(_)) {
            continue;
        }
        let Ok(law) = artifact.payload.to_json_value().decode::<norn_ir::LawIR>() else {
            continue;
        };
        let mut expressions: Vec<(String, &str)> = Vec::new();
        if let Some(cond) = &law.condition {
            expressions.push(("/payload/condition".to_owned(), cond.as_str()));
        }
        if let norn_ir::LawResponse::Predicate { expression } = &law.response {
            expressions.push((
                "/payload/response/expression".to_owned(),
                expression.as_str(),
            ));
        }
        for (index, exc) in law.exceptions.iter().enumerate() {
            expressions.push((
                format!("/payload/exceptions/{index}/condition"),
                exc.condition.as_str(),
            ));
        }
        for (pointer, expr) in expressions {
            for literal in extract_magic_numeric_literals(expr) {
                out.push(finding(
                    codes::LAW_MAGIC_CONSTANT,
                    format!(
                        "law {:?} embeds numeric literal {literal} without binding effective-dated settings; bind policy thresholds via Norn.setting",
                        law.id,
                    ),
                    &artifact.artifact_id,
                    Some(pointer.clone()),
                ));
            }
        }
    }
}

fn extract_magic_numeric_literals(expr: &str) -> Vec<String> {
    let bytes = expr.as_bytes();
    let mut index = 0_usize;
    let mut out = Vec::new();
    let mut prev_non_ws: Option<u8> = None;
    while index < bytes.len() {
        let Some(&b) = bytes.get(index) else {
            break;
        };
        if b == b'\'' || b == b'"' {
            let quote = b;
            index = index.saturating_add(1);
            while let Some(&c) = bytes.get(index) {
                index = index.saturating_add(1);
                if c == b'\\' {
                    index = index.saturating_add(1);
                } else if c == quote {
                    break;
                }
            }
            prev_non_ws = Some(quote);
            continue;
        }
        if b.is_ascii_whitespace() {
            index = index.saturating_add(1);
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            while bytes
                .get(index)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                index = index.saturating_add(1);
            }
            prev_non_ws = Some(b'a');
            continue;
        }
        let unary_minus = b == b'-'
            && bytes
                .get(index.saturating_add(1))
                .is_some_and(u8::is_ascii_digit)
            && !matches!(prev_non_ws, Some(b'a' | b'0' | b')' | b']' | b'\'' | b'"'));
        if b.is_ascii_digit() || unary_minus {
            let start = index;
            if unary_minus {
                index = index.saturating_add(1);
            }
            while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                index = index.saturating_add(1);
            }
            if bytes.get(index) == Some(&b'.')
                && bytes
                    .get(index.saturating_add(1))
                    .is_some_and(u8::is_ascii_digit)
            {
                index = index.saturating_add(1);
                while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                    index = index.saturating_add(1);
                }
            }
            if let Some(raw) = expr.get(start..index)
                && !is_trivial_numeric_literal(raw)
                && !(is_calendar_scaling_constant(raw)
                    && is_scaling_operator_context(prev_non_ws, next_non_ws_byte(bytes, index)))
            {
                out.push(raw.to_owned());
            }
            prev_non_ws = Some(b'0');
            continue;
        }
        prev_non_ws = Some(b);
        index = index.saturating_add(1);
    }
    out
}

fn next_non_ws_byte(bytes: &[u8], mut index: usize) -> Option<u8> {
    while let Some(&byte) = bytes.get(index) {
        if !byte.is_ascii_whitespace() {
            return Some(byte);
        }
        index = index.saturating_add(1);
    }
    None
}

fn is_calendar_scaling_constant(raw: &str) -> bool {
    if raw.starts_with('-') {
        return false;
    }
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, f)) => (i, f),
        None => (raw, ""),
    };
    let int_trimmed = int_part.trim_start_matches('0');
    let frac_trimmed = frac_part.trim_end_matches('0');
    matches!(
        (int_trimmed, frac_trimmed),
        ("12" | "24" | "60" | "365", "") | ("365", "25")
    )
}

const fn is_scaling_operator_context(prev_non_ws: Option<u8>, next_non_ws: Option<u8>) -> bool {
    matches!(prev_non_ws, Some(b'*' | b'/')) || matches!(next_non_ws, Some(b'*'))
}

fn is_trivial_numeric_literal(raw: &str) -> bool {
    let (neg, body) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let (int_part, frac_part) = match body.split_once('.') {
        Some((i, f)) => (i, f),
        None => (body, ""),
    };
    if frac_part.bytes().any(|b| b != b'0') {
        return false;
    }
    let trimmed = int_part.trim_start_matches('0');
    if trimmed.is_empty() {
        return true;
    }
    matches!((neg, trimmed), (_, "1") | (false, "100"))
}

#[rustfmt::skip]
#[cfg(test)]
mod tests {
    use super::extract_magic_numeric_literals;

    #[test]
    fn calendar_scaling_factors_are_exempt_only_with_scaling_operators() {
        for ok in ["self.a == self.m * 12", "self.m == self.a / 12", "self.a == 12 * self.m", "self.s == self.h * 60 * 60", "self.h == self.d * 24", "self.d == self.a / 365", "self.d == self.a / 365.25"] {
            assert!(extract_magic_numeric_literals(ok).is_empty(), "{ok}");
        }
        for hit in ["self.d <= 12", "self.d >= 12", "self.d == 12", "self.d < 12", "self.d > 12", "self.h <= 24", "self.d <= 365", "self.r * 42"] {
            assert!(!extract_magic_numeric_literals(hit).is_empty(), "{hit}");
        }
    }
}
