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

/// A read of any ancestor may return a concrete row governed by every policy
/// in that row's lineage, including policies declared on implemented interfaces.
/// Ancestry and expanded policies come from the same retained set. The
/// snapshot checks the committed identity again before using this result.
pub(super) fn row_independent_types(
    ancestry: &BTreeMap<String, BTreeSet<String>>,
    canonical_set: &str,
    policies: &[norn_ir::access::AccessIr],
) -> BTreeSet<String> {
    use norn_kernel::authz::access_analysis::{AnalysisQuery, PolicyPin, RequestStage, analyze};
    let pinned = PolicyPin {
        pin: canonical_set,
        policies,
    };
    let mut safe: BTreeSet<_> = ancestry.values().flatten().cloned().collect();
    for lineage in ancestry.values() {
        let query = AnalysisQuery {
            capability: READ_ACTION,
            stage: RequestStage::ReferenceSlice,
            policy_pin: canonical_set,
            lineage,
        };
        if analyze(&pinned, &query).independence == norn_ir::v2::label::RowIndependence::Proven {
            continue;
        }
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
