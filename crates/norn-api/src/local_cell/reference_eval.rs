//! Reference-lineage eligibility, slice-type lineage matching, and reveal
//! authorization helpers for [`super::access_eval::PolicySnapshot`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessCondition, AccessRule, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::{ActionRoot, ObjectTypeName};

use crate::scope::CellScope;

use super::access_eval::{EvalStage, PolicyRule, RulesByType, scope_satisfies};
use super::policy::LocalActor;

pub(super) fn action_declares_slice_type(
    ancestry: &BTreeMap<String, BTreeSet<String>>,
    action: &ActionRoot,
    declared_type: &ObjectTypeName,
    concrete_type: Option<&ObjectTypeName>,
) -> bool {
    let declared_matches = action.declares_slice_type(declared_type)
        || ancestry.get(declared_type.as_str()).is_some_and(|lineage| {
            lineage
                .iter()
                .any(|ty| action.declares_slice_type(&ObjectTypeName(ty.clone())))
        })
        || action.effect_program.as_ref().is_some_and(|effect| {
            ancestry
                .get(effect.target().object_kind)
                .is_some_and(|lineage| lineage.contains(declared_type.as_str()))
        });
    let concrete_matches = concrete_type.is_none_or(|concrete| {
        concrete == declared_type
            || ancestry
                .get(concrete.as_str())
                .is_some_and(|lineage| lineage.contains(declared_type.as_str()))
    });
    declared_matches && concrete_matches
}

pub(super) fn authorize_reveal(
    reveal_rules: &[AccessRule],
    actor: &LocalActor,
    marking_id: &str,
    scope: &CellScope,
) -> bool {
    reveal_rules.iter().any(|rule| {
        scope_satisfies(&rule.scope.dimensions, &EvalStage::PreStorage { scope }).is_ok()
            && rule.all_of.iter().all(|cond| match cond {
                AccessCondition::Role(role) => {
                    !role.any_of.is_empty() && actor.has_any_owned(&role.any_of)
                }
                AccessCondition::Marking(marking) => {
                    marking.any_of.iter().any(|id| id.as_str() == marking_id)
                }
                AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Entitlement(_) => false,
            })
    })
}

pub(super) fn reference_actions(
    actions: &[ActionRoot],
    governed: &RulesByType,
    safe_types: &BTreeSet<String>,
) -> BTreeSet<String> {
    let safe_type = |name: &str| safe_types.contains(name);
    actions
        .iter()
        .filter(|action| {
            let object_kind = match &action.effect_program {
                Some(
                    norn_ir::ActionEffectProgram::UpsertInputObject { object_kind, .. }
                    | norn_ir::ActionEffectProgram::FireTransition {
                        object_kind,
                        accept_receipt: None,
                        ..
                    },
                ) => object_kind.as_str(),
                Some(
                    norn_ir::ActionEffectProgram::FireTransition {
                        accept_receipt: Some(_),
                        ..
                    }
                    | norn_ir::ActionEffectProgram::MutateParentWithRows { .. },
                )
                | None => return false,
            };
            let action_ok = action.access.is_none()
                || governed.get(&action.action_id).is_some_and(|rules| {
                    !rules.is_empty() && rules.iter().all(|rule| role_only(rule))
                });
            if !action_ok {
                return false;
            }
            if action.slice_read_policy == norn_ir::SliceReadPolicy::ActionGoverned {
                return true;
            }
            safe_type(object_kind)
                && action
                    .slice
                    .iter()
                    .all(|entry| safe_type(entry.object_type.as_str()))
                && action
                    .aggregates
                    .iter()
                    .all(|entry| safe_type(entry.object_type.as_str()))
                && action
                    .create_links
                    .iter()
                    .all(|entry| safe_type(entry.target_type.as_str()))
        })
        .map(|action| action.action_id.clone())
        .collect()
}

fn role_only(rule: &AccessRule) -> bool {
    rule.all_of
        .iter()
        .all(|condition| matches!(condition, AccessCondition::Role(_)))
}

fn rule_subsumed_by_unconditional_roles(rule: &AccessRule, unconditional: &[&AccessRule]) -> bool {
    let required_scope: BTreeSet<&str> = rule.scope.dimensions.iter().map(String::as_str).collect();
    rule.all_of.iter().any(|condition| {
        let AccessCondition::Role(role) = condition else {
            return false;
        };
        !role.any_of.is_empty()
            && role.any_of.iter().all(|role_name| {
                unconditional.iter().any(|grant| {
                    grant
                        .scope
                        .dimensions
                        .iter()
                        .all(|dim| required_scope.contains(dim.as_str()))
                        && grant.all_of.iter().all(|cond| match cond {
                            AccessCondition::Role(grant_role) => {
                                grant_role.any_of.iter().any(|r| r == role_name)
                            }
                            AccessCondition::Rel(_)
                            | AccessCondition::Context(_)
                            | AccessCondition::Resource(_)
                            | AccessCondition::Marking(_)
                            | AccessCondition::Entitlement(_) => false,
                        })
                })
            })
    })
}

fn governor_has_unsubsumed_conditional_rule<'a>(
    rules: impl Iterator<Item = &'a AccessRule> + Clone,
) -> bool {
    let unconditional: Vec<&AccessRule> = rules.clone().filter(|rule| role_only(rule)).collect();
    rules
        .filter(|rule| !role_only(rule))
        .any(|rule| !rule_subsumed_by_unconditional_roles(rule, &unconditional))
}

/// A read of any ancestor may return a concrete row governed by every policy
/// in that row's lineage, including policies declared on implemented interfaces.
pub(super) fn row_independent_types(
    ancestry: &BTreeMap<String, BTreeSet<String>>,
    reads: &RulesByType,
    slice_reads: &RulesByType,
) -> BTreeSet<String> {
    let governors: BTreeSet<&str> = reads
        .keys()
        .chain(slice_reads.keys())
        .map(String::as_str)
        .collect();
    let conditional: BTreeSet<String> = governors
        .into_iter()
        .filter(|governor| {
            let empty: &[PolicyRule] = &[];
            let direct = reads.get(*governor).map_or(empty, Vec::as_slice);
            let slice = slice_reads.get(*governor).map_or(empty, Vec::as_slice);
            governor_has_unsubsumed_conditional_rule(
                direct.iter().chain(slice.iter()).map(|rule| &**rule),
            )
        })
        .map(str::to_owned)
        .collect();
    let mut safe: BTreeSet<_> = ancestry.values().flatten().cloned().collect();
    for lineage in ancestry
        .values()
        .filter(|lineage| !lineage.is_disjoint(&conditional))
    {
        for ty in lineage {
            safe.remove(ty);
        }
    }
    safe
}

fn rule_has_action(rule: &PolicyRule, target: &str) -> bool {
    rule.actions.iter().any(|id| id == target)
}

pub(super) fn index_reads(
    policies: &BTreeMap<&str, Vec<PolicyRule>>,
) -> (RulesByType, RulesByType) {
    let mut reads: BTreeMap<String, Vec<PolicyRule>> = BTreeMap::new();
    let mut slice_reads: BTreeMap<String, Vec<PolicyRule>> = BTreeMap::new();
    for rules in policies.values() {
        for rule in rules {
            if rule_has_action(rule, READ_ACTION) {
                reads
                    .entry(rule.resource_type.0.clone())
                    .or_default()
                    .push(rule.clone());
            }
            if rule_has_action(rule, SLICE_READ_ACTION) {
                slice_reads
                    .entry(rule.resource_type.0.clone())
                    .or_default()
                    .push(rule.clone());
            }
        }
    }
    (reads, slice_reads)
}

/// Every admitted object type and the names it is: itself, its transitive
/// supertypes and its interfaces.
pub(super) fn type_ancestry(model: &norn_cell::Model) -> BTreeMap<String, BTreeSet<String>> {
    let names: Vec<&str> = model
        .object_types()
        .map(|def| def.name.as_str())
        .chain(model.interfaces().map(|def| def.name.as_str()))
        .collect();
    model
        .object_types()
        .map(|def| {
            let concrete = def.name.as_str();
            let lineage = names
                .iter()
                .filter(|name| **name == concrete || model.is_a(concrete, name))
                .map(|name| (*name).to_owned())
                .collect();
            (concrete.to_owned(), lineage)
        })
        .collect()
}
