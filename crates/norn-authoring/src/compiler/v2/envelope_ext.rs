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
pub(super) fn identity(object: &ObjectDecl) -> Vec<Value> {
    object
        .unique
        .iter()
        .enumerate()
        .map(|(index, key)| json!({ "name": format!("unique_{index}"), "properties": key }))
        .collect()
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

/// The kernel scope keys and policy dimensions a domain scope requires: every
/// commit is bound to its org and environment, plus each dimension the domain
/// declares, in kernel order.
pub(super) fn scope_keys(scope: &[String]) -> (Vec<&'static str>, Vec<&'static str>) {
    let keys: BTreeMap<u8, (&str, &str)> = ["org", "environment"]
        .into_iter()
        .chain(scope.iter().map(String::as_str))
        .filter_map(scope_key)
        .collect();
    keys.into_values().unzip()
}

/// A scope dimension's kernel order, scope key and policy dimension.
fn scope_key(dimension: &str) -> Option<(u8, (&'static str, &'static str))> {
    match dimension {
        "org" => Some((0, ("orgId", "org"))),
        "tenant" => Some((1, ("tenantId", "tenant"))),
        "workspace" => Some((2, ("workspaceId", "workspace"))),
        "environment" => Some((3, ("environmentId", "environment"))),
        "business_unit" => Some((4, ("businessUnitId", "businessUnit"))),
        _ => None,
    }
}

/// The generated identity key of `object`'s naming series.
pub(super) fn naming_key(object: &ObjectDecl, timezone: Option<&str>) -> Option<Value> {
    let series = object.naming_series.as_ref()?;
    let (period, reset) = match series.reset.as_str() {
        "yearly" => ("{YYYY}-", "year"),
        "monthly" => ("{YYYY}{MM}-", "month"),
        _ => ("", "never"),
    };
    let counter = "#".repeat(usize::from(series.pad));
    Some(json!({
        "name": "naming_series",
        "properties": [series.property],
        "namingSeries": {
            "pattern": format!("{}{period}{{{counter}}}", series.prefix),
            "timezone": timezone.unwrap_or("UTC"),
            "resetPolicy": reset,
            "gapPolicy": "gapless_within_commit",
        },
    }))
}

/// The owned child collections of `object`, each backed by its link.
pub(super) fn owned_collections(object: &ObjectDecl) -> Vec<Value> {
    object
        .owned_rows
        .iter()
        .map(|(id, rows)| {
            json!({
                "id": id,
                "childType": rows.child_type,
                "rowIdProperty": rows.row_id,
                "orderingKey": rows.order,
                "cascadeOnParentDelete": rows.cascade,
                "maxRows": rows.max_rows,
            })
        })
        .collect()
}

/// The entity kinds replacing owned rows changes: the parent, and its rows
/// created, renumbered and removed.
pub(super) fn row_writes(action: &ActionDecl, writes: &mut BTreeSet<(String, &'static str)>) {
    let existing: BTreeMap<&str, &str> = action
        .contract
        .bindings
        .iter()
        .filter(|binding| binding.mode != BindingMode::Produce)
        .map(|binding| (binding.name.as_str(), binding.object_type.0.as_str()))
        .collect();
    for rows in &action.owned_rows {
        if let Some(object_type) = existing.get(rows.binding.as_str()) {
            writes.insert(((*object_type).to_owned(), "modified"));
        }
        for change in ["created", "modified", "deleted"] {
            writes.insert((rows.child_type.0.clone(), change));
        }
    }
}

/// Every object type in `objects` that a role granted an action in `access`
/// must be able to read: each bound type, each `ownedRows` child type, and
/// every transitive `extends` supertype of those types.
pub(super) fn granted_readers<'a>(
    access: &'a AccessDecl,
    objects: &[&'a ObjectDecl],
    declared: &BTreeMap<&'a str, &'a ActionDecl>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let parents: BTreeMap<&str, &str> = objects
        .iter()
        .filter_map(|object| Some((object.name.0.as_str(), object.extends.as_ref()?.0.as_str())))
        .collect();
    let mut readers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (role, actions) in &access.grants {
        for action in actions.iter().filter_map(|id| declared.get(id.as_str())) {
            let types = action
                .contract
                .bindings
                .iter()
                .map(|binding| binding.object_type.0.as_str())
                .chain(
                    action
                        .owned_rows
                        .iter()
                        .map(|rows| rows.child_type.0.as_str()),
                );
            for ty in types {
                let mut current = Some(ty);
                let mut seen = BTreeSet::new();
                while let Some(name) = current
                    && seen.insert(name)
                {
                    readers.entry(name).or_default().insert(role.as_str());
                    current = parents.get(name).copied();
                }
            }
        }
    }
    readers
}

/// Every interface an object implements that the module does not declare as
/// an object type, by name.
pub(super) fn interfaces<'a>(objects: &[&'a ObjectDecl]) -> BTreeSet<&'a str> {
    let types: BTreeSet<&str> = objects
        .iter()
        .map(|object| object.name.0.as_str())
        .collect();
    let implemented: BTreeSet<&str> = objects
        .iter()
        .flat_map(|object| &object.implements)
        .map(|name| name.0.as_str())
        .collect();
    implemented.difference(&types).copied().collect()
}
