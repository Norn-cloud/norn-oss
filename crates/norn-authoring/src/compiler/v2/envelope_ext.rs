//! Checker-native projections of the relational, effect and ABAC
//! declarations: unique keys become `EntityIR` identity keys, link writes and
//! receipts join the action's write set, transfers become quantity effects,
//! and maker-checker and resource-attribute permits become `resource` access
//! conditions. Interval exclusion, commands, timers, receipts and system
//! parameters ride in the v2 extension: a command references `ids.<binding>`
//! or `input.<field>`, which the native command environment reads as opaque.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use serde_json::{Value, json};

use super::model::{AccessDecl, ActionDecl, NoOverlapDecl, ObjectDecl};

/// The principal attribute holding the runner's subject id.
pub(super) const SUBJECT_ATTRIBUTE: &str = "subject_id";

/// `EntityIR` identity keys of `object`'s unique keys, in declaration order.
pub(super) fn identity(object: &ObjectDecl) -> Option<Value> {
    let keys: Vec<Value> = object
        .unique
        .iter()
        .enumerate()
        .map(|(index, key)| json!({ "name": format!("unique_{index}"), "properties": key }))
        .collect();
    (!keys.is_empty()).then_some(Value::Array(keys))
}

/// The interval exclusion laws on `object`.
pub(super) fn overlaps<'a>(
    laws: &[&'a NoOverlapDecl],
    object: &ObjectDecl,
) -> Vec<&'a NoOverlapDecl> {
    laws.iter()
        .copied()
        .filter(|law| law.object_type == object.name)
        .collect()
}

/// The entity kinds `action` changes through links and receipts.
pub(super) fn extra_writes(action: &ActionDecl, writes: &mut BTreeSet<(String, &'static str)>) {
    let created: BTreeSet<&str> = action
        .contract
        .bindings
        .iter()
        .filter(|binding| binding.mode == BindingMode::Produce)
        .map(|binding| binding.name.as_str())
        .collect();
    let mut touched: BTreeMap<&str, &str> = action
        .link_writes
        .iter()
        .map(|link| (link.alias.as_str(), link.object_type.0.as_str()))
        .collect();
    if let Some(receipt) = &action.accept_receipt
        && let Some(binding) = action
            .contract
            .bindings
            .iter()
            .find(|binding| binding.name == receipt.binding)
    {
        touched.insert(binding.name.as_str(), binding.object_type.0.as_str());
    }
    let aliases: BTreeSet<&str> = touched.keys().copied().collect();
    for alias in aliases.difference(&created) {
        if let Some(object_type) = touched.get(alias) {
            writes.insert(((*object_type).to_owned(), "modified"));
        }
    }
}

/// Whether `binding.property` is moved by one of `action`'s transfers.
pub(super) fn transferred(action: &ActionDecl, binding: &str, property: &str) -> bool {
    action.transfers.iter().any(|transfer| {
        transfer.property.0 == property && (transfer.from == binding || transfer.to == binding)
    })
}

/// One quantity effect per transfer, carrying its amount rule.
pub(super) fn transfer_effects(action: &ActionDecl, effects: &mut Vec<Value>) {
    for transfer in &action.transfers {
        effects.push(json!({ "ledger": transfer.ledger, "transfer": transfer }));
    }
}

/// The maker-checker conditions `access` adds to the permit rule of `action_id`.
pub(super) fn maker_checker(access: &AccessDecl, action_id: &str) -> Vec<Value> {
    access
        .abac
        .iter()
        .flat_map(|abac| &abac.maker_checker)
        .filter(|separation| separation.action == action_id)
        .map(|separation| {
            json!({ "resource": {
                "name": separation.requester_field,
                "op": "ne",
                "value": { "principalAttribute": SUBJECT_ATTRIBUTE },
            } })
        })
        .collect()
}

/// One permit rule per resource-attribute rule of `access`.
pub(super) fn abac_rules(access: &AccessDecl, dimensions: &[&str]) -> Vec<Value> {
    let Some(abac) = &access.abac else {
        return Vec::new();
    };
    abac.rules
        .iter()
        .enumerate()
        .map(|(index, rule)| {
            let mut all_of = vec![json!({ "role": { "anyOf": rule.roles } })];
            all_of.extend(rule.resource.iter().map(
                |(name, value)| json!({ "resource": { "name": name, "op": "eq", "value": value } }),
            ));
            let mut seen: BTreeSet<String> = all_of.iter().map(Value::to_string).collect();
            for condition in rule
                .actions
                .iter()
                .flat_map(|action| maker_checker(access, action))
            {
                if seen.insert(condition.to_string()) {
                    all_of.push(condition);
                }
            }
            json!({
                "ruleId": format!("abac_{index}"),
                "actions": rule.actions,
                "resourceType": rule.resource_type,
                "scope": { "dimensions": dimensions },
                "allOf": all_of,
            })
        })
        .collect()
}
