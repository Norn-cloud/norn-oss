use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionEffectProgram, ActionRoot, ObjectTypeDef};
use serde_json::{Value, json};

use super::{
    ExtractedSet, effective_object_lifecycles, effective_object_properties,
    reads::action_written_types, type_governed_subjects,
};

#[doc = " A mutation of a governed or stateful entity with no declared access coverage."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingWritePolicyFinding {
    pub action_id: String,
    pub object_type: String,
    #[doc = " Governance signals found on the target, including lifecycle property ids."]
    pub reasons: Vec<String>,
}

impl MissingWritePolicyFinding {
    pub(super) fn to_json_value(&self) -> Value {
        json!({
            "actionId": self.action_id,
            "objectType": self.object_type,
            "reasons": self.reasons,
        })
    }
}

pub(super) fn collect_missing_write_policies(set: &ExtractedSet) -> Vec<MissingWritePolicyFinding> {
    let mut governed_types = BTreeSet::new();
    let mut rule_subjects_by_action = BTreeMap::<&str, BTreeSet<&str>>::new();
    for rule in set.policies.iter().flat_map(|policy| &policy.rules) {
        let subject = rule.resource_type.as_str();
        governed_types.insert(subject);
        for action in &rule.actions {
            rule_subjects_by_action
                .entry(action.as_str())
                .or_default()
                .insert(subject);
        }
    }
    for action in set.actions.iter().filter(|action| action.access.is_some()) {
        governed_types.extend(action_written_types(action));
    }

    let mut findings = Vec::new();
    for action in set.actions.iter().filter(|action| action.access.is_none()) {
        let primary_target = action
            .effect_program
            .as_ref()
            .map(|effect| effect.target().object_kind);
        let rule_subjects = rule_subjects_by_action.get(action.action_id.as_str());
        let covers = |subjects: &BTreeSet<String>| {
            rule_subjects.is_some_and(|covered| {
                subjects
                    .iter()
                    .any(|subject| covered.contains(subject.as_str()))
            })
        };
        if let (Some(target), Some(covered)) = (primary_target, rule_subjects)
            && (covered.contains(target)
                || set
                    .object_types
                    .get(target)
                    .is_some_and(|ty| covers(&type_governed_subjects(set, ty))))
        {
            continue;
        }
        for object_type in action_written_types(action) {
            let Some(ty) = set.object_types.get(object_type) else {
                continue;
            };
            let subjects = type_governed_subjects(set, ty);
            if primary_target.is_none() && covers(&subjects) {
                continue;
            }

            let governed = subjects
                .iter()
                .any(|subject| governed_types.contains(subject.as_str()));
            let reasons = governance_reasons(set, action, ty, &subjects, governed);
            if !reasons.is_empty() {
                findings.push(MissingWritePolicyFinding {
                    action_id: action.action_id.clone(),
                    object_type: object_type.to_owned(),
                    reasons,
                });
            }
        }
    }
    findings.sort_unstable();
    findings
}

fn governance_reasons(
    set: &ExtractedSet,
    action: &ActionRoot,
    ty: &ObjectTypeDef,
    subjects: &BTreeSet<String>,
    governed: bool,
) -> Vec<String> {
    let mut reasons = BTreeSet::new();
    if governed {
        reasons.insert("governed_entity".to_owned());
    }
    let properties = effective_object_properties(set, ty);
    if properties.iter().any(|property| property.protected) {
        reasons.insert("protected_entity".to_owned());
    }
    let interfaces = subjects
        .iter()
        .filter_map(|subject| set.interfaces.get(subject));
    let marked = properties
        .iter()
        .any(|property| !property.markings.is_empty())
        || subjects
            .iter()
            .filter_map(|subject| set.object_types.get(subject))
            .any(|ancestor| !ancestor.markings.is_empty())
        || interfaces.clone().any(|interface| {
            !interface.markings.is_empty()
                || interface
                    .properties
                    .iter()
                    .any(|property| !property.markings.is_empty())
        });
    if marked {
        reasons.insert("marked_entity".to_owned());
    }
    let lifecycles = effective_object_lifecycles(set, ty)
        .into_iter()
        .chain(interfaces.flat_map(|interface| &interface.lifecycles));
    for lifecycle in lifecycles {
        let property = lifecycle.property.as_str();
        let transition_writes_property = matches!(
            &action.effect_program,
            Some(ActionEffectProgram::FireTransition {
                object_kind, lifecycle, ..
            }) if object_kind.as_str() == ty.name.as_str() && lifecycle.as_str() == property
        );
        let reason = if transition_writes_property {
            "lifecycle_mutation"
        } else {
            "lifecycle_entity"
        };
        reasons.insert(format!("{reason}:{property}"));
    }
    reasons.into_iter().collect()
}
