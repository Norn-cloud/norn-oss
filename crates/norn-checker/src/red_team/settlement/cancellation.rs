//! A local cancellation is a single state write. Every command touching
//! this type must leave it in an absorbing, explicitly completed state.
//! This excludes dispatch followed by an unacknowledged cancellation.
use norn_ir::{ActionRoot, JsonValue, Lifecycle, LifecycleOutcome, Transition, WriteChange};

use super::super::{
    ExtractedSet, action_v2_commands, action_v2_decl, action_v2_ext, v2_json_array, v2_json_get,
    v2_json_str, v2_written_enum_state,
};

fn bindings(decl: &JsonValue) -> &[JsonValue] {
    v2_json_get(decl, "contract").map_or_default(|c| v2_json_array(c, "bindings"))
}

fn matches_binding(write: &JsonValue, binding: &JsonValue, property: &str) -> bool {
    v2_json_str(binding, "name").is_some_and(|id| v2_json_str(write, "binding") == Some(id))
        && v2_json_str(write, "property") == Some(property)
        && v2_json_str(write, "objectType") == v2_json_str(binding, "objectType")
}

fn dispatch_is_final(action: &ActionRoot, kind: &str, lc: &Lifecycle) -> bool {
    let touches = action.writes.iter().any(|w| w.entity_kind == kind)
        || action
            .effect_program
            .as_ref()
            .is_some_and(|p| p.target().object_kind == kind);
    if touches && (!action.commands.is_empty() || action.effect_program.is_some()) {
        return false;
    }
    let Some(decl) = action_v2_decl(action) else {
        return !touches;
    };
    let writes = v2_json_array(decl, "writes");
    if action.commands.is_empty() && action_v2_commands(action).is_empty() {
        return writes.iter().all(|w| {
            v2_json_str(w, "objectType") != Some(kind)
                || v2_json_str(w, "property") != Some(lc.property.as_str())
                || v2_json_get(w, "rule")
                    .and_then(v2_written_enum_state)
                    .is_some()
        });
    }
    let mut matched = false;
    for binding in bindings(decl)
        .iter()
        .filter(|b| v2_json_str(b, "objectType") == Some(kind))
    {
        matched = true;
        let mut writes = writes
            .iter()
            .filter(|w| matches_binding(w, binding, lc.property.as_str()));
        let Some(state) = writes
            .next()
            .and_then(|w| v2_json_get(w, "rule"))
            .and_then(v2_written_enum_state)
        else {
            return false;
        };
        if writes.next().is_some() || !completed(lc, state) {
            return false;
        }
    }
    matched || !touches
}

fn completed(lc: &Lifecycle, state: &str) -> bool {
    lc.terminal.iter().any(|s| s == state)
        && lc
            .endings
            .iter()
            .any(|e| e.state == state && e.outcome == LifecycleOutcome::Completed)
        && !lc
            .transitions
            .iter()
            .any(|t| t.from.iter().any(|s| s == state))
}

pub(super) fn local_exit(
    set: &ExtractedSet,
    action: &ActionRoot,
    kind: &str,
    lc: &Lifecycle,
    tr: &Transition,
) -> bool {
    if !lc.events.is_empty()
        || tr.trigger.is_some()
        || tr.mode.is_some()
        || !lc
            .endings
            .iter()
            .any(|e| e.state == tr.to && e.outcome == LifecycleOutcome::Cancelled)
        || !matches!(action.writes.as_slice(), [w] if w.entity_kind == kind && w.change == WriteChange::Modified)
        || !action.commands.is_empty()
        || action.compensation.is_some()
        || action.quantity_effect.is_some()
        || action.synchronous_rule.is_some()
        || !action.create_links.is_empty()
    {
        return false;
    }
    let (Some(decl), Some(ext)) = (action_v2_decl(action), action_v2_ext(action)) else {
        return false;
    };
    let ([binding], [write]) = (bindings(decl), v2_json_array(decl, "writes")) else {
        return false;
    };
    v2_json_str(binding, "objectType") == Some(kind)
        && matches!(v2_json_str(binding, "mode"), Some("consume" | "pin"))
        && matches_binding(write, binding, lc.property.as_str())
        && v2_json_get(write, "rule").and_then(v2_written_enum_state) == Some(tr.to.as_str())
        && [decl, ext].iter().all(|obj| {
            [
                "linkWrites",
                "transfers",
                "timers",
                "ownedRows",
                "quantityEffects",
                "stateTransitions",
            ]
            .iter()
            .all(|k| v2_json_get(obj, k).is_none())
        })
        && set.actions.iter().all(|a| dispatch_is_final(a, kind, lc))
}
