mod cancellation;
mod host_stamps;

use std::collections::BTreeSet;

use norn_datalog::{
    Budget, ExecBudget, Facts, Literal, Mode, Program, RelationKind, Rule, evaluate,
};
use norn_ir::{
    ActionEffectProgram, ArtifactEnvelope, Lifecycle, LifecycleOutcome, Transition, TransitionMode,
    TransitionTrigger,
};

use super::{
    ExtractedSet, UnauthenticatedSettlementFinding, action_v2_accepts_receipt, action_v2_commands,
    action_v2_decl, as_str, atom, effective_object_lifecycles, pred, push_fact, s,
    v2_action_transitions, v2_json_array, v2_json_get, v2_json_str,
};

fn is_external_fact_transition(tr: &Transition) -> bool {
    match &tr.trigger {
        Some(TransitionTrigger::Timer { .. }) => false,
        Some(TransitionTrigger::Event { .. }) => true,
        None => tr.mode == Some(TransitionMode::Fact),
    }
}

fn collect_external_settlement_facts(set: &ExtractedSet, artifacts: &[ArtifactEnvelope]) -> Facts {
    let mut facts = Facts::new();
    let mut seen_external = BTreeSet::<String>::new();
    for (type_name, ty) in &set.object_types {
        if effective_object_lifecycles(set, ty)
            .iter()
            .any(|lc| !lc.events.is_empty())
            && seen_external.insert(type_name.clone())
        {
            push_fact(&mut facts, "has_external_event", vec![s(type_name)]);
        }
    }
    for action in &set.actions {
        let has_v2_commands = !action_v2_commands(action).is_empty();
        if !action.commands.is_empty() || has_v2_commands {
            if let Some(program) = &action.effect_program {
                let kind = program.target().object_kind.to_owned();
                if seen_external.insert(kind.clone()) {
                    push_fact(&mut facts, "has_external_event", vec![s(&kind)]);
                }
            }
            for write in &action.writes {
                if seen_external.insert(write.entity_kind.clone()) {
                    push_fact(
                        &mut facts,
                        "has_external_event",
                        vec![s(&write.entity_kind)],
                    );
                }
            }
            if let Some(v2_action) = action_v2_decl(action) {
                let contract = v2_json_get(v2_action, "contract");
                let bindings = contract.map_or_default(|c| v2_json_array(c, "bindings"));
                for entry in bindings.iter().chain(v2_json_array(v2_action, "writes")) {
                    if let Some(object_type) = v2_json_str(entry, "objectType")
                        && seen_external.insert(object_type.to_owned())
                    {
                        push_fact(&mut facts, "has_external_event", vec![s(object_type)]);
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
                push_fact(&mut facts, "uses_receipt", vec![s(&action.action_id)]);
            }
            let matched = set
                .object_types
                .get(object_kind)
                .and_then(|ty| {
                    effective_object_lifecycles(set, ty)
                        .into_iter()
                        .find(|lc| lc.property == *lifecycle)
                })
                .and_then(|lc| lc.transitions.iter().find(|tr| tr.id == *transition));
            if let Some(tr) = matched
                && is_external_fact_transition(tr)
            {
                if matches!(tr.trigger, Some(TransitionTrigger::Event { .. }))
                    && seen_external.insert(object_kind.clone())
                {
                    push_fact(&mut facts, "has_external_event", vec![s(object_kind)]);
                }
                push_fact(
                    &mut facts,
                    "fact_transition",
                    vec![s(&action.action_id), s(object_kind), s(transition.as_str())],
                );
            }
        } else if action.effect_program.is_none() {
            collect_v2_settlement_facts(set, artifacts, action, has_v2_commands, &mut facts);
        }
    }
    facts
}

fn lifecycle_transition<'a>(
    set: &'a ExtractedSet,
    object_type: &str,
    wanted: impl Fn(&Lifecycle) -> bool,
    tr_id: &str,
) -> Option<(&'a Lifecycle, &'a Transition)> {
    effective_object_lifecycles(set, set.object_types.get(object_type)?)
        .into_iter()
        .filter(|lc| wanted(lc))
        .find_map(|lc| {
            lc.transitions
                .iter()
                .find(|tr| tr.id.as_str() == tr_id)
                .map(|tr| (lc, tr))
        })
}

fn stamp_problem(
    set: &ExtractedSet,
    artifacts: &[ArtifactEnvelope],
    (action_id, object_type, tr_id): (&str, &str, &str),
) -> Option<String> {
    let action = set.actions.iter().find(|a| a.action_id == action_id)?;
    let found = lifecycle_transition(set, object_type, |_| true, tr_id)?;
    cancellation::local_exit(set, artifacts, action, object_type, found).err()?
}

fn is_v2_settlement_transition(
    set: &ExtractedSet,
    artifacts: &[ArtifactEnvelope],
    action: &norn_ir::ActionRoot,
    (object_type, lc_prop, tr_id): (&str, &str, &str),
    has_v2_commands: bool,
) -> bool {
    lifecycle_transition(
        set,
        object_type,
        |lc| lc.property.as_str() == lc_prop,
        tr_id,
    )
    .is_some_and(|(lc, tr)| {
        if matches!(tr.trigger, Some(TransitionTrigger::Timer { .. })) {
            return false;
        }
        if !has_v2_commands
            && !lc.endings.is_empty()
            && set.entity_v2_extensions.contains_key(object_type)
            && lc.terminal.contains(&tr.to)
            && cancellation::local_exit(set, artifacts, action, object_type, (lc, tr)).is_err()
        {
            return true;
        }
        is_external_fact_transition(tr)
            || (!has_v2_commands
                && (lc.immutable.contains(&tr.to)
                    || lc.endings.iter().any(|e| {
                        e.state == tr.to && matches!(e.outcome, LifecycleOutcome::Completed)
                    })
                    || (lc.immutable.is_empty()
                        && lc.endings.is_empty()
                        && lc.terminal.contains(&tr.to))))
    })
}

fn collect_v2_settlement_facts(
    set: &ExtractedSet,
    artifacts: &[ArtifactEnvelope],
    action: &norn_ir::ActionRoot,
    has_v2_commands: bool,
    facts: &mut Facts,
) {
    let transitions = v2_action_transitions(set, action);
    if action_v2_decl(action).is_none() && transitions.is_empty() {
        return;
    }
    if action_v2_accepts_receipt(action) {
        push_fact(facts, "uses_receipt", vec![s(&action.action_id)]);
    }
    for (object_type, lc_prop, tr_id) in transitions {
        if is_v2_settlement_transition(
            set,
            artifacts,
            action,
            (&object_type, &lc_prop, &tr_id),
            has_v2_commands,
        ) {
            push_fact(
                facts,
                "fact_transition",
                vec![s(&action.action_id), s(&object_type), s(&tr_id)],
            );
        }
    }
}

pub(super) fn run_external_settlement_check(
    set: &ExtractedSet,
    artifacts: &[ArtifactEnvelope],
    eval_errors: &mut Vec<String>,
) -> Vec<UnauthenticatedSettlementFinding> {
    let program = Program {
        version: norn_datalog::Version::V1,
        predicates: vec![
            pred("has_external_event", 1, RelationKind::Input),
            pred("fact_transition", 3, RelationKind::Input),
            pred("uses_receipt", 1, RelationKind::Input),
            pred("unauth_settlement", 3, RelationKind::Derived),
        ],
        rules: vec![Rule {
            id: "receipt_bound_external_fact".to_owned(),
            mode: Mode::Validation,
            head: atom("unauth_settlement", &["A", "T", "Tr"]),
            body: vec![
                Literal::Positive(atom("has_external_event", &["T"])),
                Literal::Positive(atom("fact_transition", &["A", "T", "Tr"])),
                Literal::Negative(atom("uses_receipt", &["A"])),
            ],
        }],
    };
    let facts = collect_external_settlement_facts(set, artifacts);
    let eval = match evaluate(&program, &facts, Budget::default(), ExecBudget::default()) {
        Ok(eval) => eval,
        Err(err) => {
            eval_errors.push(format!("external_settlement: {err:?}"));
            return Vec::new();
        }
    };
    let mut out: Vec<UnauthenticatedSettlementFinding> = eval
        .relations
        .into_iter()
        .find(|rel| rel.predicate == "unauth_settlement")
        .into_iter()
        .flat_map(|rel| rel.tuples)
        .filter_map(|tuple| match tuple.as_slice() {
            [a, t, tr] => Some(UnauthenticatedSettlementFinding {
                action_id: as_str(a).to_owned(),
                object_type: as_str(t).to_owned(),
                transition_id: as_str(tr).to_owned(),
                stamp_problem: stamp_problem(set, artifacts, (as_str(a), as_str(t), as_str(tr))),
            }),
            _ => None,
        })
        .collect();
    out.sort();
    out
}
