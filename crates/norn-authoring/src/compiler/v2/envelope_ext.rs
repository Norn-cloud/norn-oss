#![doc = " Checker-native projections of the relational, effect and ABAC"]
#![doc = " declarations: unique keys become `EntityIR` identity keys, link writes and"]
#![doc = " receipts join the action's write set, transfers become quantity effects,"]
#![doc = " and maker-checker and resource-attribute permits become `resource` access"]
#![doc = " conditions. Interval exclusion, commands, timers, receipts and system"]
#![doc = " parameters ride in the v2 extension: a command references `ids.<binding>`"]
#![doc = " or `input.<field>`, which the native command environment reads as opaque."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use serde_json::{Map, Value, json};

use super::model::{AccessDecl, ActionDecl, InheritedSingleton, NoOverlapDecl, ObjectDecl};

#[doc = " The principal attribute holding the runner's subject id."]
pub(super) const SUBJECT_ATTRIBUTE: &str = "subject_id";

#[doc = " `EntityIR` identity keys of `object`'s own (non-inherited) unique keys."]
pub(super) fn identity(object: &ObjectDecl) -> Vec<Value> {
    object
        .unique
        .iter()
        .enumerate()
        .skip(object.inherited.unique_prefix)
        .map(|(index, key)| json!({ "name": format!("unique_{index}"), "properties": key }))
        .collect()
}

#[doc = " The interval exclusion laws on `object`."]
pub(super) fn overlaps<'a>(
    laws: &[&'a NoOverlapDecl],
    object: &ObjectDecl,
) -> Vec<&'a NoOverlapDecl> {
    laws.iter()
        .copied()
        .filter(|law| law.object_type == object.name)
        .collect()
}

#[doc = " The entity kinds `action` changes through links and receipts."]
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

#[doc = " Whether `binding.property` is moved by one of `action`'s transfers."]
pub(super) fn transferred(action: &ActionDecl, binding: &str, property: &str) -> bool {
    action.transfers.iter().any(|transfer| {
        transfer.property.0 == property && (transfer.from == binding || transfer.to == binding)
    })
}

#[doc = " One quantity effect per transfer, carrying its amount rule."]
pub(super) fn transfer_effects(action: &ActionDecl, effects: &mut Vec<Value>) {
    for transfer in &action.transfers {
        effects.push(json!({ "ledger": transfer.ledger, "transfer": transfer }));
    }
}

#[doc = " The maker-checker conditions `access` adds to the permit rule of `action_id`."]
pub(super) fn maker_checker(access: &AccessDecl, action_id: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for separation in access
        .abac
        .iter()
        .flat_map(|abac| &abac.maker_checker)
        .filter(|separation| separation.action == action_id)
    {
        if seen.insert(separation.requester_field.0.as_str()) {
            out.push(json!({ "resource": {
                "name": separation.requester_field,
                "op": "ne",
                "value": { "principalAttribute": SUBJECT_ATTRIBUTE },
            } }));
        }
    }
    out
}

#[doc = " Primary-binding `IndependentActor` conditions `access` adds to the permit"]
#[doc = " rule of `action`, when `action` binds at most one row of its primary type."]
pub(super) fn sod_primary_conditions(access: &AccessDecl, action: &ActionDecl) -> Vec<Value> {
    let Some(primary) = BindingMode::PRIMARY_ORDER.into_iter().find_map(|mode| {
        action
            .contract
            .bindings
            .iter()
            .find(|binding| binding.mode == mode)
    }) else {
        return Vec::new();
    };
    if primary.mode == BindingMode::Produce
        || action
            .contract
            .bindings
            .iter()
            .any(|b| b.name != primary.name && b.object_type == primary.object_type)
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for decl in &access.separation_of_duties {
        let norn_ir::access::SeparationOfDutiesDecl::IndependentActor {
            action: decl_action,
            resource_type,
            binding,
            actor_fields,
            ..
        } = decl
        else {
            continue;
        };
        if decl_action != &action.contract.action_id || *resource_type != primary.object_type {
            continue;
        }
        if binding.as_deref().is_some_and(|name| name != primary.name) {
            continue;
        }
        for field in actor_fields {
            if seen.insert(field.0.as_str()) {
                out.push(json!({ "resource": {
                    "name": field,
                    "op": "ne",
                    "value": { "principalAttribute": SUBJECT_ATTRIBUTE },
                } }));
            }
        }
    }
    out
}

#[doc = " Runtime `makerChecker` clauses derived from typed `IndependentActor`"]
#[doc = " declarations across every binding (primary or non-primary) of `action`."]
pub(super) fn action_sod_makers(
    access_map: &BTreeMap<&str, &AccessDecl>,
    action: &ActionDecl,
) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for access in access_map.values() {
        for decl in &access.separation_of_duties {
            let norn_ir::access::SeparationOfDutiesDecl::IndependentActor {
                action: decl_action,
                resource_type,
                binding,
                actor_fields,
                ..
            } = decl
            else {
                continue;
            };
            if decl_action != &action.contract.action_id {
                continue;
            }
            let Some(resolved) = resolve_sod_binding(action, resource_type, binding.as_deref())
            else {
                continue;
            };
            for field in actor_fields {
                if seen.insert((resolved.name.as_str(), field.0.as_str())) {
                    out.push(json!({
                        "binding": resolved.name,
                        "requesterField": field,
                    }));
                }
            }
        }
    }
    out
}

fn resolve_sod_binding<'a>(
    action: &'a ActionDecl,
    resource_type: &norn_ir::ObjectTypeName,
    binding: Option<&str>,
) -> Option<&'a ResourceBinding> {
    match binding {
        Some(name) => action
            .contract
            .bindings
            .iter()
            .find(|b| b.name == name && b.mode != BindingMode::Produce),
        None => action
            .contract
            .bindings
            .iter()
            .find(|b| b.mode != BindingMode::Produce && b.object_type == *resource_type),
    }
}

#[doc = " One permit rule per resource-attribute rule of `access`."]
pub(super) fn abac_rules(
    access: &AccessDecl,
    dimensions: &[&str],
    declared: &BTreeMap<&str, &ActionDecl>,
) -> Vec<Value> {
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
            for condition in rule.actions.iter().flat_map(|action_id| {
                let mut conds = maker_checker(access, action_id);
                if let Some(action) = declared.get(action_id.as_str()) {
                    conds.extend(sod_primary_conditions(access, action));
                }
                conds
            }) {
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

#[doc = " The kernel scope keys and policy dimensions a domain scope requires: every"]
#[doc = " commit is bound to its org and environment, plus each dimension the domain"]
#[doc = " declares, in kernel order."]
pub(super) fn scope_keys(scope: &[String]) -> (Vec<&'static str>, Vec<&'static str>) {
    let keys: BTreeMap<u8, (&str, &str)> = ["org", "environment"]
        .into_iter()
        .chain(scope.iter().map(String::as_str))
        .filter_map(scope_key)
        .collect();
    keys.into_values().unzip()
}

#[doc = " A scope dimension's kernel order, scope key and policy dimension."]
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

#[doc = " The generated identity key of `object`'s own (non-inherited) naming series."]
pub(super) fn naming_key(object: &ObjectDecl, timezone: Option<&str>) -> Option<Value> {
    if BTreeSet::contains(
        &object.inherited.singletons,
        &InheritedSingleton::NamingSeries,
    ) {
        return None;
    }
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

#[doc = " The own (non-inherited) owned child collections of `object`, each backed by its link."]
pub(super) fn owned_collections(object: &ObjectDecl) -> Vec<Value> {
    object
        .owned_rows
        .iter()
        .filter(|(id, _)| !BTreeSet::contains(&object.inherited.owned_rows, *id))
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

#[doc = " The entity kinds replacing owned rows changes: the parent, and its rows"]
#[doc = " created, renumbered and removed."]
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

#[doc = " Effective `norn.read` roles for every object type in `namespace`:"]
#[doc = " - Direct readers are `access.roles`, non-empty `access.reveal` roles, and"]
#[doc = "   each role granted an action whose bindings or `ownedRows` name the type."]
#[doc = " - A role granted a subtype is propagated upward only to ancestors in"]
#[doc = "   `namespace` that already have direct readers, preventing an ungoverned"]
#[doc = "   base type from gaining a rule that would widen ungranted siblings."]
#[doc = " - Any ungoverned descendant of a widened ancestor receives an explicit"]
#[doc = "   sibling boundary holding its pre-propagation ancestor readers."]
pub(super) fn read_roles_by_object<'a>(
    namespace: &str,
    access: &'a AccessDecl,
    objects: &[&'a ObjectDecl],
    declared: &BTreeMap<&'a str, &'a ActionDecl>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let in_ns = |id: &str| id.rsplit_once('.').map_or(id, |(ns, _)| ns) == namespace;
    let parents: BTreeMap<&str, &str> = objects
        .iter()
        .filter_map(|object| Some((object.name.0.as_str(), object.extends.as_ref()?.0.as_str())))
        .collect();
    let mut base_roles: BTreeSet<&str> = access.roles.iter().map(String::as_str).collect();
    base_roles.extend(
        access
            .reveal
            .iter()
            .filter(|(_, markings)| !markings.is_empty())
            .map(|(role, _)| role.as_str()),
    );
    let mut direct: BTreeMap<&str, BTreeSet<&str>> = objects
        .iter()
        .map(|object| object.name.0.as_str())
        .filter(|name| in_ns(name))
        .map(|name| (name, base_roles.clone()))
        .collect();
    let mut grants: Vec<(&str, &str)> = Vec::new();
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
                if let Some(roles) = direct.get_mut(ty) {
                    roles.insert(role.as_str());
                }
                grants.push((ty, role.as_str()));
            }
        }
    }
    let mut effective = direct.clone();
    let mut widened: BTreeSet<&str> = BTreeSet::new();
    let mut descendant_grants: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (ty, role) in grants {
        let mut current = parents.get(ty).copied();
        let mut seen = BTreeSet::from([ty]);
        while let Some(ancestor) = current
            && seen.insert(ancestor)
        {
            if let Some(direct_roles) = direct.get(ancestor) {
                descendant_grants.entry(ancestor).or_default().insert(role);
                if !direct_roles.is_empty()
                    && let Some(roles) = effective.get_mut(ancestor)
                    && roles.insert(role)
                {
                    widened.insert(ancestor);
                }
            }
            current = parents.get(ancestor).copied();
        }
    }
    if !widened.is_empty() {
        for object in objects {
            let name = object.name.0.as_str();
            if direct.get(name).is_some_and(BTreeSet::is_empty)
                && let Some(mut roles) = sibling_boundary(name, &parents, &direct, &widened)
            {
                if let Some(extra) = descendant_grants.get(name) {
                    roles.extend(extra.iter().copied());
                }
                effective.insert(name, roles);
            }
        }
    }
    effective
}

#[doc = " Pre-propagation governing reader roles for an ungoverned subtype beneath a"]
#[doc = " widened nearest governed ancestor, keeping sibling grants from widening"]
#[doc = " ungranted branches while leaving unwidened governed parents intact."]
fn sibling_boundary<'a>(
    name: &'a str,
    parents: &BTreeMap<&'a str, &'a str>,
    direct: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    widened: &BTreeSet<&'a str>,
) -> Option<BTreeSet<&'a str>> {
    let mut current = parents.get(name).copied();
    let mut seen = BTreeSet::from([name]);
    while let Some(ancestor) = current
        && seen.insert(ancestor)
    {
        if let Some(roles) = direct.get(ancestor)
            && !roles.is_empty()
        {
            if widened.get(ancestor).is_some() {
                return Some(roles.clone());
            }
            return None;
        }
        current = parents.get(ancestor).copied();
    }
    None
}

#[doc = " Every interface directly implemented by a local object that this module"]
#[doc = " does not declare as an object type, by name."]
pub(super) fn interfaces<'a>(objects: &[&'a ObjectDecl]) -> BTreeSet<&'a str> {
    let types: BTreeSet<&str> = objects
        .iter()
        .map(|object| object.name.0.as_str())
        .collect();
    let implemented: BTreeSet<&str> = objects
        .iter()
        .flat_map(|object| {
            object
                .implements
                .iter()
                .filter(|iface| !BTreeSet::contains(&object.inherited.implements, *iface))
                .map(|name| name.0.as_str())
        })
        .collect();
    implemented.difference(&types).copied().collect()
}

#[doc = " The closed JSON Schema of one action call, `{ ids, input }`: the id of"]
#[doc = " every bound object and the checked input, as the typed client sends it."]
pub(super) fn call_schema(action: &ActionDecl) -> Value {
    let ids: Map<String, Value> = action
        .contract
        .bindings
        .iter()
        .map(|binding| (binding.name.clone(), json!({ "type": "string" })))
        .collect();
    let id_names: Vec<&String> = ids.keys().collect();
    let mut fields = Map::new();
    let mut required = Vec::new();
    for (name, ty) in &action.input_schema {
        fields.insert(name.clone(), input_schema(ty));
        if !matches!(ty, CoreType::Option { .. }) {
            required.push(name.clone());
        }
    }
    let call = if required.is_empty() {
        vec!["ids"]
    } else {
        vec!["ids", "input"]
    };
    json!({
        "type": "object",
        "properties": {
            "ids": { "type": "object", "properties": ids, "required": id_names, "additionalProperties": false },
            "input": { "type": "object", "properties": fields, "required": required, "additionalProperties": false },
        },
        "required": call,
        "additionalProperties": false,
    })
}

#[doc = " The closed JSON Schema of one action input."]
fn input_schema(ty: &CoreType) -> Value {
    match ty {
        CoreType::Bool => json!({ "type": "boolean" }),
        CoreType::Int(_) => json!({ "type": "integer" }),
        CoreType::Decimal(spec) => {
            json!({ "type": "number", "nornType": { "kind": "decimal", "scale": spec.scale } })
        }
        CoreType::Quantity(spec) => {
            json!({ "type": "number", "nornType": { "kind": "decimal", "scale": spec.amount.scale } })
        }
        CoreType::Enum { values } => json!({ "type": "string", "enum": values }),
        CoreType::Option { inner } => {
            let mut schema = input_schema(inner);
            if !matches!(
                inner.as_ref(),
                CoreType::List { .. } | CoreType::Record { .. } | CoreType::JsonExt
            ) && let Some(object) = schema.as_object_mut()
                && let Some(kind) = object
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            {
                object.insert("type".to_owned(), json!([kind, "null"]));
            }
            schema
        }
        CoreType::List { elem, .. } => json!({
            "type": "array",
            "items": input_schema(elem),
        }),
        CoreType::Record { members } => {
            let mut properties = Map::new();
            let mut required = Vec::new();
            for (name, field_ty) in members {
                if !matches!(field_ty, CoreType::Option { .. }) {
                    required.push(name.clone());
                }
                properties.insert(name.clone(), input_schema(field_ty));
            }
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": properties,
                "required": required,
            })
        }
        CoreType::JsonExt => json!({ "type": "object" }),
        CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration => json!({ "type": "string" }),
    }
}

#[doc = " Grants the dedicated timer service role (`norn.timer`) read access to every"]
#[doc = " object type bound by a timer-targeted action governed by `policy_id`."]
pub(super) fn add_timer_read_roles<'a>(
    policy_id: &str,
    actions: &[&'a ActionDecl],
    timer_targets: &BTreeSet<&str>,
    read_roles: &mut BTreeMap<&'a str, BTreeSet<&'a str>>,
) {
    for action in actions {
        if action.access == policy_id
            && BTreeSet::contains(timer_targets, action.contract.action_id.as_str())
        {
            for ty in action
                .contract
                .bindings
                .iter()
                .map(|binding| binding.object_type.0.as_str())
                .chain(
                    action
                        .owned_rows
                        .iter()
                        .map(|rows| rows.child_type.0.as_str()),
                )
            {
                if let Some(roles) = read_roles.get_mut(ty) {
                    roles.insert("norn.timer");
                }
            }
        }
    }
}
