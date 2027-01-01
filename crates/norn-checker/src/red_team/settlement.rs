mod cancellation;

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::v2::{
    ColumnType, TypedValue, V2Atom, V2Budget, V2Literal, V2Predicate, V2Program, V2Rule, V2Term,
    evaluate_v2,
};
use norn_datalog::{Facts, RelationKind};
use norn_ir::{
    ActionEffectProgram, LifecycleOutcome, Transition, TransitionMode, TransitionTrigger,
};

use super::{
    ExtractedSet, UnauthenticatedSettlementFinding, action_v2_accepts_receipt, action_v2_commands,
    action_v2_decl, as_str, effective_object_lifecycles, push_fact, s, v2_action_transitions,
    v2_json_array, v2_json_get, v2_json_str,
};

fn is_external_fact_transition(tr: &Transition) -> bool {
    match &tr.trigger {
        Some(TransitionTrigger::Timer { .. }) => false,
        Some(TransitionTrigger::Event { .. }) => true,
        None => tr.mode == Some(TransitionMode::Fact),
    }
}

fn collect_external_settlement_facts(set: &ExtractedSet) -> Facts {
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
            collect_v2_settlement_facts(set, action, has_v2_commands, &mut facts);
        }
    }
    facts
}

fn is_v2_settlement_transition(
    set: &ExtractedSet,
    action: &norn_ir::ActionRoot,
    object_type: &str,
    lc_prop: &str,
    tr_id: &str,
    has_v2_commands: bool,
) -> bool {
    set.object_types
        .get(object_type)
        .and_then(|ty| {
            effective_object_lifecycles(set, ty)
                .into_iter()
                .find(|lc| lc.property.as_str() == lc_prop)
        })
        .and_then(|lc| {
            lc.transitions
                .iter()
                .find(|tr| tr.id.as_str() == tr_id)
                .map(|tr| (lc, tr))
        })
        .is_some_and(|(lc, tr)| {
            if matches!(tr.trigger, Some(TransitionTrigger::Timer { .. })) {
                return false;
            }
            if !has_v2_commands
                && !lc.endings.is_empty()
                && set.entity_v2_extensions.contains_key(object_type)
                && lc.terminal.contains(&tr.to)
                && !cancellation::local_exit(set, action, object_type, lc, tr)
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
        if is_v2_settlement_transition(set, action, &object_type, &lc_prop, &tr_id, has_v2_commands)
        {
            push_fact(
                facts,
                "fact_transition",
                vec![s(&action.action_id), s(&object_type), s(&tr_id)],
            );
        }
    }
}

fn v2_atom(predicate: &str, vars: &[&str]) -> V2Atom {
    V2Atom {
        predicate: predicate.to_owned(),
        terms: vars.iter().map(|v| V2Term::Var((*v).to_owned())).collect(),
    }
}

pub(super) fn run_external_settlement_check(
    set: &ExtractedSet,
    eval_errors: &mut Vec<String>,
) -> Vec<UnauthenticatedSettlementFinding> {
    let program = V2Program {
        predicates: vec![
            V2Predicate {
                name: "has_external_event".to_owned(),
                columns: vec![ColumnType::Text],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "fact_transition".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Text, ColumnType::Text],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "uses_receipt".to_owned(),
                columns: vec![ColumnType::Text],
                kind: RelationKind::Input,
                lattice: None,
            },
            V2Predicate {
                name: "unauth_settlement".to_owned(),
                columns: vec![ColumnType::Text, ColumnType::Text, ColumnType::Text],
                kind: RelationKind::Derived,
                lattice: None,
            },
        ],
        rules: vec![V2Rule {
            id: "receipt_bound_external_fact".to_owned(),
            head: v2_atom("unauth_settlement", &["A", "T", "Tr"]),
            body: vec![
                V2Literal::Positive(v2_atom("has_external_event", &["T"])),
                V2Literal::Positive(v2_atom("fact_transition", &["A", "T", "Tr"])),
                V2Literal::Negative(v2_atom("uses_receipt", &["A"])),
            ],
            guards: Vec::new(),
            aggregate: None,
        }],
    };
    let raw_facts = collect_external_settlement_facts(set);
    let mut v2_facts: BTreeMap<String, Vec<Vec<TypedValue>>> = BTreeMap::new();
    for (pred_name, rows) in raw_facts {
        let converted = rows
            .into_iter()
            .map(|row| {
                row.iter()
                    .map(|val| TypedValue::Text(as_str(val).to_owned()))
                    .collect()
            })
            .collect();
        v2_facts.insert(pred_name, converted);
    }
    let eval = match evaluate_v2(&program, &v2_facts, V2Budget::default(), false) {
        Ok(eval) => eval,
        Err(err) => {
            eval_errors.push(format!("external_settlement: {err:?}"));
            return Vec::new();
        }
    };
    let mut out: Vec<UnauthenticatedSettlementFinding> = eval
        .tuples("unauth_settlement")
        .iter()
        .filter_map(|tuple| match tuple.as_slice() {
            [TypedValue::Text(a), TypedValue::Text(t), TypedValue::Text(tr)] => {
                Some(UnauthenticatedSettlementFinding {
                    action_id: a.clone(),
                    object_type: t.clone(),
                    transition_id: tr.clone(),
                })
            }
            _ => None,
        })
        .collect();
    out.sort();
    out
}
