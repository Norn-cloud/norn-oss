#![doc = " Cedar action applicability for effect programs and command-only actions."]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use norn_ir::{ActionEffectProgram, ActionRoot, JsonValue};

use super::{CedarLoss, CedarObjectTypes, add_loss, writer_resource_kinds};

const V2_EXTENSION: &str = "norn.v2/1.0.0";

pub(super) fn v2_action_resource_kinds(action: &ActionRoot) -> BTreeSet<&str> {
    if action.synchronous_rule.is_some() {
        return BTreeSet::new();
    }
    let Some(v2_action) = action
        .extensions
        .as_ref()
        .and_then(|ext| ext.get(V2_EXTENSION))
        .and_then(JsonValue::as_object)
        .and_then(|ext| ext.get("action"))
        .and_then(JsonValue::as_object)
    else {
        return BTreeSet::new();
    };
    let mut kinds: BTreeSet<&str> = action
        .writes
        .iter()
        .map(|write| write.entity_kind.as_str())
        .collect();
    if let Some(bindings) = v2_action
        .get("contract")
        .and_then(JsonValue::as_object)
        .and_then(|contract| contract.get("bindings"))
        .and_then(JsonValue::as_array)
    {
        for binding in bindings {
            if let Some(object_type) = binding
                .as_object()
                .and_then(|entry| entry.get("objectType"))
                .and_then(JsonValue::as_string)
            {
                kinds.insert(object_type);
            }
        }
    }
    if let Some(owned_rows) = v2_action.get("ownedRows").and_then(JsonValue::as_array) {
        for rows in owned_rows {
            if let Some(child_type) = rows
                .as_object()
                .and_then(|entry| entry.get("childType"))
                .and_then(JsonValue::as_string)
            {
                kinds.insert(child_type);
            }
        }
    }
    kinds
}

pub(super) fn render_actions(
    schema: &mut String,
    types: &CedarObjectTypes<'_>,
    actions: &[ActionRoot],
    rules: &[norn_ir::access::AccessRule],
    losses: &mut BTreeSet<CedarLoss>,
) {
    let mut grouped_actions: BTreeMap<&str, Vec<&ActionRoot>> = BTreeMap::new();
    for action in actions {
        grouped_actions
            .entry(action.action_id.as_str())
            .or_default()
            .push(action);
    }
    for (action_id, definitions) in grouped_actions {
        if definitions.len() != 1 {
            add_loss(
                losses,
                action_id.to_owned(),
                "duplicate action id is ambiguous",
            );
            continue;
        }
        let Some(action) = definitions.first().copied() else {
            continue;
        };
        add_loss(
            losses,
            action_id.to_owned(),
            "ActionIR context values are not typed by the projection; only scope is declared",
        );
        report_action_losses(action, losses);
        let Some(resource_kinds) = action_resource_kinds(types, action, rules, losses) else {
            continue;
        };
        let resources: Vec<&str> = types
            .projected_subtypes_for_kinds(&resource_kinds)
            .into_iter()
            .map(|(_, cedar_name)| cedar_name)
            .collect();
        if resources.is_empty() {
            add_loss(
                losses,
                action_id.to_owned(),
                "action object kind is not a projected object type",
            );
            continue;
        }
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible; its trait signature still returns Result"
        )]
        let _ = writeln!(
            schema,
            "  action \"{}\" appliesTo {{\n    principal: [Actor],\n    resource: [{}],\n    context: {{\n      scope: Scope\n    }}\n  }};",
            action_id.escape_debug(),
            resources.join(", ")
        );
    }
}

fn action_resource_kinds<'a>(
    types: &'a CedarObjectTypes<'a>,
    action: &'a ActionRoot,
    rules: &'a [norn_ir::access::AccessRule],
    losses: &mut BTreeSet<CedarLoss>,
) -> Option<BTreeSet<&'a str>> {
    let Some(program) = &action.effect_program else {
        let v2_kinds = v2_action_resource_kinds(action);
        if !v2_kinds.is_empty() {
            return Some(v2_kinds);
        }
        if action.writes.is_empty() && !action.commands.is_empty() {
            let kinds: BTreeSet<_> = rules
                .iter()
                .filter(|rule| rule.actions.contains(&action.action_id))
                .map(|rule| rule.resource_type.as_str())
                .collect();
            if !kinds.is_empty() {
                return Some(kinds);
            }
        }
        add_loss(
            losses,
            action.action_id.clone(),
            "action has no effect program, so no resource type can be projected",
        );
        return None;
    };
    let kind = program.target().object_kind;
    let mut resource_kinds = BTreeSet::from([kind]);
    resource_kinds.extend(writer_resource_kinds(action, program));
    if let ActionEffectProgram::MutateParentWithRows { collections, .. } = program {
        let lineage = types.lineages.get(kind).cloned().unwrap_or_default();
        for collection in collections {
            let child_type = lineage.iter().find_map(|object_type| {
                object_type
                    .links
                    .iter()
                    .find(|link| link.id.as_str() == collection.id.as_str())
                    .map(|link| link.target.as_str())
            });
            if let Some(child_type) = child_type {
                resource_kinds.insert(child_type);
            } else {
                add_loss(
                    losses,
                    format!("{}/{}", action.action_id, collection.id.as_str()),
                    "owned collection has no projected parent link",
                );
            }
        }
    }
    Some(resource_kinds)
}

fn report_action_losses(action: &ActionRoot, losses: &mut BTreeSet<CedarLoss>) {
    let action_id = action.action_id.as_str();
    if action.title.is_some() || action.description.is_some() {
        add_loss(
            losses,
            action_id.to_owned(),
            "action title or description is not represented",
        );
    }
    if !action.preconditions.is_empty() {
        add_loss(
            losses,
            action_id.to_owned(),
            "action preconditions are not represented in Cedar schema",
        );
    }
    if !action.writes.is_empty() {
        add_loss(
            losses,
            action_id.to_owned(),
            "action write-set semantics are not represented in Cedar schema",
        );
    }
    if action.access.is_some() {
        add_loss(
            losses,
            action_id.to_owned(),
            "ActionIR access reference is not represented in Cedar schema",
        );
    }
    if !action.scope_required.is_empty() {
        add_loss(
            losses,
            action_id.to_owned(),
            "action-specific required scope dimensions are not represented",
        );
    }
    add_loss(
        losses,
        action_id.to_owned(),
        "action input and output schemas are not represented in Cedar schema",
    );
}
