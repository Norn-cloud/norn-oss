//! Governed/protected entity read-policy coverage check (`RED-TEAM-1`).
//!
//! Flags any non-system object type that is write-governed (targeted by a
//! non-read `AccessIR` rule or written by an access-governed action) or carries
//! `protected` / marked properties (directly or inherited), yet has no explicit
//! `norn.read` policy rule covering it (directly, via supertype/interface
//! lineage, or via a generic entitlement rule).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ActionEffectProgram;
use norn_ir::access::{MARKING_RESOURCE_TYPE, READ_ACTION, SLICE_READ_ACTION};

use super::{
    ExtractedSet, MissingReadPolicyFinding, effective_object_properties, type_governed_subjects,
};

fn is_system_type(name: &str) -> bool {
    name.starts_with("norn.") || name.starts_with("source.")
}

fn action_written_types(action: &norn_ir::ActionRoot) -> BTreeSet<String> {
    let mut targets = BTreeSet::new();
    for write in &action.writes {
        targets.insert(write.entity_kind.clone());
    }
    if let Some(effect) = &action.effect_program {
        match effect {
            ActionEffectProgram::UpsertInputObject { object_kind, .. }
            | ActionEffectProgram::FireTransition { object_kind, .. }
            | ActionEffectProgram::MutateParentWithRows { object_kind, .. } => {
                targets.insert(object_kind.clone());
            }
        }
    }
    targets
}

pub(super) fn collect_missing_read_policies(set: &ExtractedSet) -> Vec<MissingReadPolicyFinding> {
    let mut read_covered_subjects = BTreeSet::<String>::new();
    let mut has_generic_read = false;
    let mut write_rules_by_subject = BTreeMap::<String, BTreeSet<String>>::new();

    for policy in &set.policies {
        if !policy.generic_rules.is_empty() {
            has_generic_read = true;
        }
        for rule in &policy.rules {
            let subject = rule.resource_type.as_str();
            if subject == MARKING_RESOURCE_TYPE || is_system_type(subject) {
                continue;
            }
            if rule
                .actions
                .iter()
                .any(|action| action == READ_ACTION || action == SLICE_READ_ACTION)
            {
                read_covered_subjects.insert(subject.to_owned());
            }
            let has_non_read_action = rule
                .actions
                .iter()
                .any(|action| action != READ_ACTION && action != SLICE_READ_ACTION);
            if has_non_read_action {
                write_rules_by_subject
                    .entry(subject.to_owned())
                    .or_default()
                    .insert(format!(
                        "write_policy:{}#{}",
                        policy.policy_id, rule.rule_id
                    ));
            }
        }
    }

    let mut governed_action_writers = BTreeMap::<String, BTreeSet<String>>::new();
    for action in &set.actions {
        if action.access.is_none() {
            continue;
        }
        for target in action_written_types(action) {
            if !is_system_type(&target) {
                governed_action_writers
                    .entry(target)
                    .or_default()
                    .insert(format!("governed_action:{}", action.action_id));
            }
        }
    }

    let mut out = Vec::new();
    for (type_name, ty) in &set.object_types {
        if is_system_type(type_name) {
            continue;
        }
        let subjects = type_governed_subjects(set, ty);
        if has_generic_read
            || subjects
                .iter()
                .any(|subject| read_covered_subjects.contains(subject))
        {
            continue;
        }

        let mut reasons = BTreeSet::<String>::new();
        for subject in &subjects {
            if let Some(rules) = write_rules_by_subject.get(subject) {
                reasons.extend(rules.iter().cloned());
            }
            if let Some(actions) = governed_action_writers.get(subject) {
                reasons.extend(actions.iter().cloned());
            }
        }
        for prop in effective_object_properties(set, ty) {
            if prop.protected {
                reasons.insert(format!("protected_property:{}", prop.id.as_str()));
            }
            if !prop.markings.is_empty() {
                reasons.insert(format!("marked_property:{}", prop.id.as_str()));
            }
        }

        if !reasons.is_empty() {
            out.push(MissingReadPolicyFinding {
                object_type: type_name.clone(),
                reasons: reasons.into_iter().collect(),
            });
        }
    }
    out.sort();
    out
}
