//! Modeling-gap lint rules (`NORN-GAP-001`..`NORN-GAP-004`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactPayload, FactChangeOp, JsonValue, ObjectTypeDef,
    ObjectTypeName, PropertyType, TransitionMode,
};

use super::finding;
use super::model::{LintSet, Origin, Owned};
use crate::Diagnostic;
use crate::lifecycle_writes::{FactSchema, fact_decisions};

/// Diagnostic codes of the modeling-gap rules.
pub mod codes {
    pub const UNATTACHED_STATE_ENUM: &str = "ontology.lint.unattached_state_enum";
    pub const MISSING_UPPER_LIFECYCLE: &str = "ontology.lint.missing_upper_lifecycle";
    pub const UNWIRED_LIFECYCLE_TRANSITION: &str = "ontology.lint.unwired_lifecycle_transition";
    pub const LAW_MAGIC_CONSTANT: &str = "ontology.lint.law_magic_constant";
}

pub(super) fn lint_gaps(set: &LintSet<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for owned in set.candidate_object_types() {
        if !owned.def.immutable {
            let props = lifecycle_properties_of_object(set, &owned.def);
            let iter = owned
                .def
                .properties
                .iter()
                .enumerate()
                .map(|(i, p)| (i, p.id.as_str(), &p.property_type));
            check_state_enums(set, owned, owned.def.name.as_str(), iter, &props, &mut out);
        }
    }
    for owned in set.interfaces.iter().filter(|o| o.is_candidate()) {
        let props: BTreeSet<&str> = owned
            .def
            .contract_owners(|name| set.interface(name))
            .into_iter()
            .flat_map(|o| o.lifecycles.iter().map(|l| l.property.as_str()))
            .collect();
        let iter = owned
            .def
            .properties
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.id.as_str(), &p.property_type));
        check_state_enums(set, owned, owned.def.name.as_str(), iter, &props, &mut out);
    }
    for owned in set.candidate_object_types() {
        check_missing_upper_lifecycle(set, owned, &mut out);
    }
    check_unwired_lifecycle_transitions(set, &mut out);
    check_law_magic_constants(set, &mut out);
    out
}

fn has_str(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

fn has_transition_op(schema: &FactSchema<'_>) -> bool {
    schema.ops().contains(&FactChangeOp::Transition)
}

fn is_state_property_name(id: &str) -> bool {
    id == "status" || id == "state" || id.ends_with("_status") || id.ends_with("_state")
}

fn is_multi_value_enum(set: &LintSet<'_>, property_type: &PropertyType) -> bool {
    if let PropertyType::Enum { values } = property_type {
        values.len() >= 2
    } else if let PropertyType::Ref { name, .. } = property_type {
        set.property_type(name).is_some_and(
            |def| matches!(&def.property_type, PropertyType::Enum { values } if values.len() >= 2),
        )
    } else {
        false
    }
}

fn lifecycle_properties_of_object<'a>(
    set: &'a LintSet<'_>,
    def: &'a ObjectTypeDef,
) -> BTreeSet<&'a str> {
    let mut props: BTreeSet<&str> = def.lifecycles.iter().map(|l| l.property.as_str()).collect();
    if let Some(eff) = set.effective(&def.name) {
        props.extend(eff.lifecycles.iter().map(|l| l.lifecycle.property.as_str()));
    }
    for a in set.ancestry(&def.name) {
        props.extend(a.def.lifecycles.iter().map(|l| l.property.as_str()));
    }
    props
}

fn check_state_enums<'p, T>(
    set: &LintSet<'_>,
    owned: &Owned<'_, T>,
    type_name: &str,
    properties: impl Iterator<Item = (usize, &'p str, &'p PropertyType)>,
    lifecycle_props: &BTreeSet<&str>,
    out: &mut Vec<Diagnostic>,
) {
    for (index, id, prop_ty) in properties {
        if is_state_property_name(id)
            && !has_str(lifecycle_props, id)
            && is_multi_value_enum(set, prop_ty)
        {
            out.push(finding(
                codes::UNATTACHED_STATE_ENUM,
                format!("enum property {id:?} of {type_name:?} looks like a state field but has no lifecycle state machine attached"),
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
    if !lifecycle_properties_of_object(set, &owned.def).is_empty() {
        return;
    }
    let ancestors: BTreeSet<&str> = set
        .ancestry(&owned.def.name)
        .into_iter()
        .map(|e| e.def.name.as_str())
        .collect();
    for (index, link) in owned.def.links.iter().enumerate() {
        if has_str(&ancestors, link.target.as_str()) {
            continue;
        }
        let Some(target) = set.object_type(&link.target) else {
            continue;
        };
        if target.origin != Origin::Base
            || lifecycle_properties_of_object(set, &target.def).is_empty()
        {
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
    fired: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
}

impl WiredTransitions {
    fn record(&mut self, set: &LintSet<'_>, obj: &str, lc: &str, tr: &str) {
        let mut insert = |name: &str| {
            self.fired
                .entry(name.to_owned())
                .or_default()
                .entry(lc.to_owned())
                .or_default()
                .insert(tr.to_owned());
        };
        insert(obj);
        for a in set.ancestry(&ObjectTypeName(obj.to_owned())) {
            insert(a.def.name.as_str());
        }
    }

    fn is_fired(&self, obj: &str, lc: &str, tr: &str) -> bool {
        self.fired
            .get(obj)
            .and_then(|m| m.get(lc))
            .is_some_and(|s| s.contains(tr))
    }
}

fn collect_wired_transitions(set: &LintSet<'_>) -> WiredTransitions {
    let mut wired = WiredTransitions::default();
    for artifact in set.candidates {
        if let ArtifactPayload::Action(payload) = &artifact.payload {
            wired.has_behavior = true;
            let raw = payload.to_json_value();
            if let Ok(root) = raw.decode::<ActionRoot>()
                && let Some(ActionEffectProgram::FireTransition {
                    object_kind,
                    lifecycle,
                    transition,
                    ..
                }) = &root.effect_program
            {
                wired.record(set, object_kind, lifecycle.as_str(), transition.as_str());
            }
            record_v2_transitions(set, &raw, &mut wired);
        } else if matches!(artifact.payload, ArtifactPayload::Rule(_)) {
            wired.has_behavior = true;
        }
    }
    for (artifact, output) in fact_decisions(set.candidates.iter()) {
        if let Some(emitted) = crate::lifecycle_writes::rule_emitted_transitions(artifact) {
            for (ty, lc, tr) in emitted {
                wired.record(set, &ty, &lc, &tr);
            }
        } else if let Some(schema) = FactSchema::of(&output)
            && has_transition_op(&schema)
        {
            for ty in schema.values("objectType").unwrap_or_default() {
                for lc in schema.values("lifecycle").unwrap_or_default() {
                    for tr in schema.values("transition").unwrap_or_default() {
                        wired.record(set, ty, lc, tr);
                    }
                }
            }
        }
    }
    wired
}

fn jget<'a>(v: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    v.as_object()?.get(key)
}

fn jstr<'a>(v: &'a JsonValue, key: &str) -> Option<&'a str> {
    jget(v, key)?.as_string()
}

fn record_v2_transitions(set: &LintSet<'_>, payload: &JsonValue, wired: &mut WiredTransitions) {
    let writes = jget(payload, "extensions")
        .and_then(|e| jget(e, "norn.v2/1.0.0"))
        .and_then(|v2| jget(v2, "action"))
        .and_then(|a| jget(a, "writes"))
        .and_then(JsonValue::as_array)
        .unwrap_or_default();
    for w in writes {
        let (Some(obj), Some(prop)) = (jstr(w, "objectType"), jstr(w, "property")) else {
            continue;
        };
        let state = jget(w, "rule")
            .and_then(|r| jget(r, "program"))
            .and_then(written_state);
        let Some(owned) = set.object_type(&ObjectTypeName(obj.to_owned())) else {
            continue;
        };
        for lc in owned
            .def
            .lifecycles
            .iter()
            .filter(|l| l.property.as_str() == prop)
        {
            for tr in &lc.transitions {
                if state.is_none_or(|s| tr.to == s) {
                    wired.record(set, obj, prop, tr.id.as_str());
                }
            }
        }
    }
}

fn written_state(program: &JsonValue) -> Option<&str> {
    let body = jget(program, "body")?;
    let result = jget(body, "result").and_then(json_u64)?;
    let bound = jget(body, "lets")?
        .as_array()?
        .iter()
        .find(|b| jget(b, "id").and_then(json_u64) == Some(result))?;
    let op = jget(bound, "op")?;
    if jstr(op, "kind")? != "const" {
        return None;
    }
    let val = jget(op, "value")?;
    (jstr(val, "kind")? == "enum")
        .then(|| jstr(val, "value"))
        .flatten()
}

fn json_u64(value: &JsonValue) -> Option<u64> {
    let JsonValue::Number(num) = value else {
        return None;
    };
    let text = num.to_string();
    text.strip_suffix(".0").unwrap_or(&text).parse().ok()
}

fn check_unwired_lifecycle_transitions(set: &LintSet<'_>, out: &mut Vec<Diagnostic>) {
    let wired = collect_wired_transitions(set);
    if !wired.has_behavior {
        return;
    }
    for owned in set.candidate_object_types() {
        for (lc_i, lc) in owned.def.lifecycles.iter().enumerate() {
            for (tr_i, tr) in lc.transitions.iter().enumerate() {
                if tr.trigger.is_some()
                    || tr.mode == Some(TransitionMode::Fact)
                    || wired.is_fired(
                        owned.def.name.as_str(),
                        lc.property.as_str(),
                        tr.id.as_str(),
                    )
                {
                    continue;
                }
                out.push(finding(
                    codes::UNWIRED_LIFECYCLE_TRANSITION,
                    format!(
                        "lifecycle transition {:?} on {:?}.{:?} is not fired by any action or rule in this artifact set",
                        tr.id.as_str(),
                        owned.def.name.as_str(),
                        lc.property.as_str(),
                    ),
                    &owned.artifact.artifact_id,
                    Some(owned.at(&format!("/lifecycles/{lc_i}/transitions/{tr_i}/id"))),
                ));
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
        let mut progs = Vec::new();
        if let Some(c) = &law.condition {
            progs.push(("/payload/condition".to_owned(), c));
        }
        if let norn_ir::LawResponse::Predicate { expression } = &law.response {
            progs.push(("/payload/response/expression".to_owned(), expression));
        }
        for (i, exc) in law.exceptions.iter().enumerate() {
            progs.push((format!("/payload/exceptions/{i}/condition"), &exc.condition));
        }
        for (ptr, prog) in progs {
            for lit in crate::law_core::extract_magic_numeric_literals(prog) {
                out.push(finding(
                    codes::LAW_MAGIC_CONSTANT,
                    format!(
                        "law {:?} embeds numeric literal {lit} without binding effective-dated settings; bind policy thresholds via Norn.setting",
                        law.id,
                    ),
                    &artifact.artifact_id,
                    Some(ptr.clone()),
                ));
            }
        }
    }
}
