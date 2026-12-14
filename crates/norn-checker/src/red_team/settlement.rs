//! Unauthenticated external settlement Datalog check for `RED-TEAM-1`.

use std::collections::BTreeSet;

use norn_datalog::Facts;
use norn_ir::{
    ActionEffectProgram, ActionRoot, JsonValue, Lifecycle, LifecycleOutcome, Transition,
    TransitionMode, TransitionTrigger, WriteChange,
};

use super::{
    ExtractedSet, RedTeamIndex, UnauthenticatedSettlementFinding, action_v2_accepts_receipt,
    action_v2_commands, action_v2_decl, action_v2_ext, as_str, collect_tuples, eval_program,
    program_spec, push_strs, v2_bindings, v2_json_array, v2_json_get, v2_json_str,
    v2_written_enum_state,
};

fn is_external_fact_transition(tr: &Transition) -> bool {
    match &tr.trigger {
        Some(TransitionTrigger::Timer { .. }) => false,
        Some(TransitionTrigger::Event { .. }) => true,
        None => tr.mode == Some(TransitionMode::Fact),
    }
}

fn matches_binding(write: &JsonValue, binding: &JsonValue, property: &str) -> bool {
    v2_json_str(binding, "name").is_some_and(|id| v2_json_str(write, "binding") == Some(id))
        && v2_json_str(write, "property") == Some(property)
        && v2_json_str(write, "objectType") == v2_json_str(binding, "objectType")
}

fn completed_absorbing(lc: &Lifecycle, state: &str) -> bool {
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
    for binding in v2_bindings(decl) {
        if v2_json_str(binding, "objectType") != Some(kind) {
            continue;
        }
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
        if writes.next().is_some() || !completed_absorbing(lc, state) {
            return false;
        }
    }
    matched || !touches
}

fn local_exit(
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
    let ([binding], [write]) = (v2_bindings(decl), v2_json_array(decl, "writes")) else {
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

fn is_v2_settlement_transition(
    index: &RedTeamIndex<'_>,
    action: &ActionRoot,
    object_type: &str,
    lc_prop: &str,
    tr_id: &str,
    has_v2_commands: bool,
) -> bool {
    let Some((lc, tr)) = index
        .types
        .get(object_type)
        .and_then(|info| info.find_transition(lc_prop, tr_id))
    else {
        return false;
    };
    if matches!(tr.trigger, Some(TransitionTrigger::Timer { .. })) {
        return false;
    }
    if !has_v2_commands
        && !lc.endings.is_empty()
        && index.set.entity_v2_extensions.contains_key(object_type)
        && lc.terminal.contains(&tr.to)
        && !local_exit(index.set, action, object_type, lc, tr)
    {
        return true;
    }
    is_external_fact_transition(tr)
        || (!has_v2_commands
            && (lc.immutable.contains(&tr.to)
                || lc
                    .endings
                    .iter()
                    .any(|e| e.state == tr.to && matches!(e.outcome, LifecycleOutcome::Completed))
                || (lc.immutable.is_empty()
                    && lc.endings.is_empty()
                    && lc.terminal.contains(&tr.to))))
}

fn mark_external<'a>(seen: &mut BTreeSet<&'a str>, facts: &mut Facts, object_type: &'a str) {
    if seen.insert(object_type) {
        push_strs(facts, "has_external_event", &[object_type]);
    }
}

fn collect_external_settlement_facts(index: &RedTeamIndex<'_>) -> Facts {
    let mut facts = Facts::new();
    let mut seen_external = BTreeSet::<&str>::new();
    for (&type_name, info) in &index.types {
        if info.has_lc_events() {
            mark_external(&mut seen_external, &mut facts, type_name);
        }
    }
    for (idx, action) in index.set.actions.iter().enumerate() {
        let has_v2_commands = !action_v2_commands(action).is_empty();
        if !action.commands.is_empty() || has_v2_commands {
            if let Some(program) = &action.effect_program {
                mark_external(&mut seen_external, &mut facts, program.target().object_kind);
            }
            for write in &action.writes {
                mark_external(&mut seen_external, &mut facts, &write.entity_kind);
            }
            if let Some(v2_action) = action_v2_decl(action) {
                for entry in v2_bindings(v2_action)
                    .iter()
                    .chain(v2_json_array(v2_action, "writes"))
                {
                    if let Some(ot) = v2_json_str(entry, "objectType") {
                        mark_external(&mut seen_external, &mut facts, ot);
                    }
                }
            }
        }
        if let Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            accept_receipt,
            ..
        }) = &action.effect_program
        {
            if accept_receipt.is_some() {
                push_strs(&mut facts, "uses_receipt", &[&action.action_id]);
            }
            if let Some((_, tr)) = index
                .types
                .get(object_kind.as_str())
                .and_then(|info| info.find_transition(lifecycle.as_str(), transition.as_str()))
                && is_external_fact_transition(tr)
            {
                if matches!(tr.trigger, Some(TransitionTrigger::Event { .. })) {
                    mark_external(&mut seen_external, &mut facts, object_kind);
                }
                push_strs(
                    &mut facts,
                    "fact_transition",
                    &[&action.action_id, object_kind, transition.as_str()],
                );
            }
        } else if action.effect_program.is_none() {
            let transitions = index.v2_transitions(idx);
            if action_v2_decl(action).is_none() && transitions.is_empty() {
                continue;
            }
            if action_v2_accepts_receipt(action) {
                push_strs(&mut facts, "uses_receipt", &[&action.action_id]);
            }
            for (ot, lc_prop, tr_id) in transitions {
                if is_v2_settlement_transition(index, action, ot, lc_prop, tr_id, has_v2_commands) {
                    push_strs(
                        &mut facts,
                        "fact_transition",
                        &[&action.action_id, ot, tr_id],
                    );
                }
            }
        }
    }
    facts
}

pub(super) fn run_external_settlement_check(
    index: &RedTeamIndex<'_>,
    eval_errors: &mut Vec<String>,
) -> Vec<UnauthenticatedSettlementFinding> {
    let program = program_spec(
        "has_external_event/1 fact_transition/3 uses_receipt/1",
        "unauth_settlement/3",
        "receipt_bound_external_fact: ?unauth_settlement(A,T,Tr) :- has_external_event(T), fact_transition(A,T,Tr), !uses_receipt(A)",
    );
    let facts = collect_external_settlement_facts(index);
    let Some(eval) = eval_program("external_settlement", &program, &facts, eval_errors) else {
        return Vec::new();
    };
    collect_tuples(&eval, "unauth_settlement", |tuple| match tuple {
        [a, t, tr] => Some(UnauthenticatedSettlementFinding {
            action_id: as_str(a).to_owned(),
            object_type: as_str(t).to_owned(),
            transition_id: as_str(tr).to_owned(),
        }),
        _ => None,
    })
}
