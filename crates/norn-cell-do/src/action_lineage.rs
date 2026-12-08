//! Shared reference-lineage eligibility, pre-storage rule stripping, and
//! slice-type ancestry helpers for hosted and dev cell policies.

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::Model;
use norn_ir::access::{AccessCondition, AccessRule, ResourceOperand};
use norn_ir::{ActionEffectProgram, ActionRoot, ObjectTypeName, SliceReadPolicy};

use crate::actions::ActionPolicy;
use crate::reads::DeclaredReads;

/// Strip row-dependent `Resource(_)` predicates from each rule for pre-storage
/// action authorization, returning the stripped rules and a map from each
/// rule's `rule_id` to any `PrincipalAttribute` names referenced by its
/// stripped resource conditions.
pub(crate) fn strip_pre_storage_rules(
    rules: &[AccessRule],
) -> (Vec<AccessRule>, BTreeMap<String, BTreeSet<String>>) {
    let mut principal_attrs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let stripped = rules
        .iter()
        .map(|rule| {
            let mut copy = rule.clone();
            let mut attrs = BTreeSet::new();
            copy.all_of = rule
                .all_of
                .iter()
                .filter_map(|condition| match condition {
                    AccessCondition::Resource(res) => {
                        if let ResourceOperand::PrincipalAttribute(attr) = &res.value {
                            attrs.insert(attr.principal_attribute.clone());
                        }
                        None
                    }
                    AccessCondition::Role(_)
                    | AccessCondition::Rel(_)
                    | AccessCondition::Context(_)
                    | AccessCondition::Marking(_)
                    | AccessCondition::Entitlement(_) => Some(condition.clone()),
                })
                .collect();
            if !attrs.is_empty() {
                principal_attrs.insert(copy.rule_id.clone(), attrs);
            }
            copy
        })
        .collect();
    (stripped, principal_attrs)
}

/// Concrete type -> itself, transitive supertypes, and implemented interfaces.
pub(crate) fn type_ancestry(model: &Model) -> BTreeMap<String, BTreeSet<String>> {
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

/// Whether `action` declares `declared_type` (or an ancestor/lineage type)
/// in its slice, aggregates, effect target, or `createLinks`, and any
/// concrete subtype `concrete_type` belongs to that lineage.
pub(crate) fn action_declares_slice_type(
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

/// Whether `action` qualifies for reference-lineage precision under `policy`
/// (with `allow_ungoverned` true only on the loopback dev host) and `reads`.
pub(crate) fn supports_action_reference_lineage(
    action: &ActionRoot,
    policy: Option<&ActionPolicy>,
    reads: Option<&DeclaredReads>,
    allow_ungoverned: bool,
) -> bool {
    let object_kind = match &action.effect_program {
        Some(
            ActionEffectProgram::UpsertInputObject { object_kind, .. }
            | ActionEffectProgram::FireTransition {
                object_kind,
                accept_receipt: None,
                ..
            },
        ) => object_kind.as_str(),
        Some(
            ActionEffectProgram::FireTransition {
                accept_receipt: Some(_),
                ..
            }
            | ActionEffectProgram::MutateParentWithRows { .. },
        )
        | None => return false,
    };
    let action_ok = (allow_ungoverned && action.access.is_none())
        || policy.is_some_and(|policy| policy.is_role_only(&action.action_id));
    if !action_ok {
        return false;
    }
    if action.slice_read_policy == SliceReadPolicy::ActionGoverned {
        return true;
    }
    let Some(reads) = reads else {
        return false;
    };
    reads.is_row_independent(object_kind)
        && action
            .slice
            .iter()
            .all(|entry| reads.is_row_independent(entry.object_type.as_str()))
        && action
            .aggregates
            .iter()
            .all(|entry| reads.is_row_independent(entry.object_type.as_str()))
        && action
            .create_links
            .iter()
            .all(|entry| reads.is_row_independent(entry.target_type.as_str()))
}
