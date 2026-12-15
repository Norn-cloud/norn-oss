//! Recursive lifecycle separation-of-duties (`SoD`) Datalog check for `RED-TEAM-1`.

mod v2_creators;
mod v2_guard;

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{
    Budget, ExecBudget, Facts, Literal, Mode, Program, RelationKind, Rule, evaluate,
};
use norn_ir::access::{AccessCondition, AccessRule, ResourceCompareOp, ResourceOperand};
use norn_ir::{ActionEffectProgram, LifecycleOutcome, UpsertWriteMode, WriteChange};

use super::{
    ExtractedSet, SelfRatifiableFinding, action_v2_accepts_receipt, action_v2_decl, as_str, atom,
    collect_rule_roles, effective_object_lifecycles, effective_protected_props,
    is_principal_identity_attr, pred, push_fact, s, v2_action_transitions, v2_json_array,
    v2_json_get, v2_json_str,
};

/// Properties written exclusively from `__norn_actor_id` in v2 actions are
/// host-populated creator/requester fields equivalent to v1 `protected` props.
fn v2_host_actor_props(set: &ExtractedSet) -> BTreeMap<String, BTreeSet<String>> {
    let mut actor_only: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut caller_written: BTreeSet<(String, String)> = BTreeSet::new();
    for action in &set.actions {
        let Some(v2_action) = action_v2_decl(action) else {
            continue;
        };
        for write in v2_json_array(v2_action, "writes") {
            let (Some(obj), Some(prop)) = (
                v2_json_str(write, "objectType"),
                v2_json_str(write, "property"),
            ) else {
                continue;
            };
            let rule = v2_json_get(write, "rule");
            let used = rule.map_or_default(super::writes::v2_rule_used_params);
            if used.len() == 1 && BTreeSet::contains(&used, "__norn_actor_id") {
                actor_only
                    .entry(obj.to_owned())
                    .or_default()
                    .insert(prop.to_owned());
            } else {
                caller_written.insert((obj.to_owned(), prop.to_owned()));
            }
        }
    }
    for (obj, prop) in caller_written {
        if let Some(props) = actor_only.get_mut(&obj) {
            props.remove(&prop);
        }
    }
    actor_only
}

fn sod_protected_props<'a>(
    set: &'a ExtractedSet,
    ty: &'a norn_ir::ObjectTypeDef,
    v2_actor_props: &'a BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<&'a str> {
    let mut props = effective_protected_props(set, ty);
    let mut current = Some(ty);
    for _ in 0..=set.object_types.len() {
        let Some(cur) = current else {
            break;
        };
        if let Some(host_props) = v2_actor_props.get(cur.name.as_str()) {
            props.extend(host_props.iter().map(String::as_str));
        }
        current = super::parent_object_type(set, cur);
    }
    props
}

/// Only credit a policy `ne principal.<identity>` check as `SoD` when the
/// compared resource field is a declared `protected` property or a v2
/// host-populated actor property on the rule's resource type.
fn rule_has_sod(
    set: &ExtractedSet,
    rule: &AccessRule,
    v2_actor_props: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let Some(ty) = set.object_types.get(rule.resource_type.as_str()) else {
        return false;
    };
    let protected_props = sod_protected_props(set, ty, v2_actor_props);
    if protected_props.is_empty() {
        return false;
    }
    rule.all_of.iter().any(|cond| {
        matches!(
            cond,
            AccessCondition::Resource(res)
                if matches!(res.op, ResourceCompareOp::Ne)
                    && protected_props.contains(res.name.as_str())
                    && matches!(
                        &res.value,
                        ResourceOperand::PrincipalAttribute(pa)
                            if is_principal_identity_attr(&pa.principal_attribute)
                    )
        )
    })
}

fn has_v2_actor_tracking(
    set: &ExtractedSet,
    ty: &norn_ir::ObjectTypeDef,
    tracked_types: &BTreeSet<String>,
) -> bool {
    let mut current = Some(ty);
    for _ in 0..=set.object_types.len() {
        let Some(cur) = current else {
            break;
        };
        if BTreeSet::contains(tracked_types, cur.name.as_str()) {
            return true;
        }
        current = super::parent_object_type(set, cur);
    }
    false
}

fn collect_sod_entity_facts(
    set: &ExtractedSet,
    v2_actor_props: &BTreeMap<String, BTreeSet<String>>,
    actor_tracked_types: &BTreeSet<String>,
    facts: &mut Facts,
) {
    for (type_name, ty) in &set.object_types {
        if !sod_protected_props(set, ty, v2_actor_props).is_empty()
            || has_v2_actor_tracking(set, ty, actor_tracked_types)
        {
            push_fact(facts, "protected_creator", vec![s(type_name)]);
        }
        for lc in effective_object_lifecycles(set, ty) {
            let lc_prop = lc.property.as_str();
            for state in &lc.immutable {
                push_fact(
                    facts,
                    "sensitive_state",
                    vec![s(type_name), s(lc_prop), s(state)],
                );
            }
            for ending in &lc.endings {
                if matches!(ending.outcome, LifecycleOutcome::Completed) {
                    push_fact(
                        facts,
                        "sensitive_state",
                        vec![s(type_name), s(lc_prop), s(&ending.state)],
                    );
                }
            }
            if set.entity_v2_extensions.contains_key(type_name) {
                for state in &lc.terminal {
                    push_fact(
                        facts,
                        "sensitive_state",
                        vec![s(type_name), s(lc_prop), s(state)],
                    );
                }
            }
            for tr in &lc.transitions {
                push_fact(
                    facts,
                    "transition_target",
                    vec![s(type_name), s(lc_prop), s(tr.id.as_str()), s(&tr.to)],
                );
                for from in &tr.from {
                    push_fact(
                        facts,
                        "transition_edge",
                        vec![
                            s(type_name),
                            s(lc_prop),
                            s(tr.id.as_str()),
                            s(from),
                            s(&tr.to),
                        ],
                    );
                }
            }
        }
    }
}

fn collect_policy_grant_summary<'a>(
    set: &'a ExtractedSet,
    v2_actor_props: &BTreeMap<String, BTreeSet<String>>,
) -> (BTreeMap<&'a str, (usize, usize)>, BTreeSet<String>) {
    let mut action_policy_grants = BTreeMap::<&str, (usize, usize)>::new();
    let mut all_policy_roles = BTreeSet::<String>::new();
    all_policy_roles.insert("*".to_owned());
    for policy in &set.policies {
        for rule in &policy.rules {
            all_policy_roles.extend(collect_rule_roles(rule));
            let sod = rule_has_sod(set, rule, v2_actor_props);
            for action_id in &rule.actions {
                let entry = action_policy_grants.entry(action_id.as_str()).or_default();
                entry.0 = entry.0.saturating_add(1);
                if sod {
                    entry.1 = entry.1.saturating_add(1);
                }
            }
        }
    }
    (action_policy_grants, all_policy_roles)
}

fn collect_sod_facts(set: &ExtractedSet) -> Facts {
    let v2_actor_props = v2_host_actor_props(set);
    let ambiguous = ambiguous_actions(set);
    let v2_creators = v2_creators::analyze_v2_creators(set, &ambiguous);
    let mut facts = Facts::new();
    collect_sod_entity_facts(
        set,
        &v2_actor_props,
        &v2_creators.actor_tracked_types,
        &mut facts,
    );
    let (action_policy_grants, all_policy_roles) =
        collect_policy_grant_summary(set, &v2_actor_props);
    let mut create_actions = BTreeMap::<String, Vec<String>>::new();
    let mut transition_actions = BTreeMap::<String, Vec<(String, String, String)>>::new();
    for action in &set.actions {
        let unique = !BTreeSet::contains(&ambiguous, action.action_id.as_str());
        let universal_policy_sod = action_policy_grants
            .get(action.action_id.as_str())
            .is_some_and(|&(total, with_sod)| total > 0 && total == with_sod);
        if unique && !action.independent_of.is_empty() {
            push_fact(&mut facts, "action_independent", vec![s(&action.action_id)]);
        }
        if unique && (!action.independent_of.is_empty() || universal_policy_sod) {
            push_fact(&mut facts, "action_has_sod", vec![s(&action.action_id)]);
        }
        match &action.effect_program {
            Some(ActionEffectProgram::UpsertInputObject {
                object_kind,
                write_mode: UpsertWriteMode::CreateOnly | UpsertWriteMode::Upsert,
                ..
            }) => {
                create_actions
                    .entry(action.action_id.clone())
                    .or_default()
                    .push(object_kind.clone());
            }
            Some(ActionEffectProgram::FireTransition {
                object_kind,
                lifecycle,
                transition,
                accept_receipt,
                ..
            }) => {
                if unique && accept_receipt.is_some() {
                    push_fact(&mut facts, "uses_receipt", vec![s(&action.action_id)]);
                }
                push_fact(
                    &mut facts,
                    "transition_action",
                    vec![
                        s(&action.action_id),
                        s(object_kind),
                        s(lifecycle.as_str()),
                        s(transition.as_str()),
                    ],
                );
                transition_actions
                    .entry(action.action_id.clone())
                    .or_default()
                    .push((
                        object_kind.clone(),
                        lifecycle.as_str().to_owned(),
                        transition.as_str().to_owned(),
                    ));
            }
            Some(
                ActionEffectProgram::UpsertInputObject {
                    write_mode: UpsertWriteMode::UpdateOnly | UpsertWriteMode::DraftOnly { .. },
                    ..
                }
                | ActionEffectProgram::MutateParentWithRows { .. },
            ) => {}
            None => collect_v2_sod_action_facts(
                set,
                action,
                unique.then_some(&v2_creators.immutable_creator_props),
                &mut create_actions,
                &mut transition_actions,
                &mut facts,
            ),
        }
    }
    collect_sod_policy_facts(
        set,
        &v2_actor_props,
        &all_policy_roles,
        &create_actions,
        &transition_actions,
        &mut facts,
    );
    facts
}

fn collect_v2_sod_action_facts(
    set: &ExtractedSet,
    action: &norn_ir::ActionRoot,
    immutable_creator_props: Option<&BTreeMap<String, BTreeSet<String>>>,
    create_actions: &mut BTreeMap<String, Vec<String>>,
    transition_actions: &mut BTreeMap<String, Vec<(String, String, String)>>,
    facts: &mut Facts,
) {
    let transitions = v2_action_transitions(set, action);
    let v2_action = action_v2_decl(action);
    if v2_action.is_none() && transitions.is_empty() {
        return;
    }
    let guarded_transitions = immutable_creator_props
        .map_or_default(|props| v2_guard::v2_guarded_sod_transitions(set, action, props));
    if immutable_creator_props.is_some() && action_v2_accepts_receipt(action) {
        push_fact(facts, "uses_receipt", vec![s(&action.action_id)]);
    }
    let mut created = BTreeSet::new();
    if let Some(decl) = v2_action
        && let Some(contract) = v2_json_get(decl, "contract")
    {
        for binding in v2_json_array(contract, "bindings") {
            if v2_json_str(binding, "mode") == Some("produce")
                && let Some(object_type) = v2_json_str(binding, "objectType")
            {
                created.insert(object_type.to_owned());
            }
        }
    }
    for write in &action.writes {
        if write.change == WriteChange::Created {
            created.insert(write.entity_kind.clone());
        }
    }
    if !created.is_empty() {
        create_actions
            .entry(action.action_id.clone())
            .or_default()
            .extend(created);
    }
    for (object_type, lc_prop, tr_id) in transitions {
        if BTreeSet::contains(
            &guarded_transitions,
            &(object_type.clone(), lc_prop.clone(), tr_id.clone()),
        ) {
            push_fact(
                facts,
                "action_transition_sod",
                vec![
                    s(&action.action_id),
                    s(&object_type),
                    s(&lc_prop),
                    s(&tr_id),
                ],
            );
        }
        push_fact(
            facts,
            "transition_action",
            vec![
                s(&action.action_id),
                s(&object_type),
                s(&lc_prop),
                s(&tr_id),
            ],
        );
        transition_actions
            .entry(action.action_id.clone())
            .or_default()
            .push((object_type, lc_prop, tr_id));
    }
}

fn collect_sod_policy_facts(
    set: &ExtractedSet,
    v2_actor_props: &BTreeMap<String, BTreeSet<String>>,
    all_policy_roles: &BTreeSet<String>,
    create_actions: &BTreeMap<String, Vec<String>>,
    transition_actions: &BTreeMap<String, Vec<(String, String, String)>>,
    facts: &mut Facts,
) {
    let mut seen_create_grant = BTreeSet::<(String, String)>::new();
    for policy in &set.policies {
        for (idx, rule) in policy.rules.iter().enumerate() {
            let rule_key = format!("{}#{}#{}", policy.policy_id, rule.rule_id, idx);
            let explicit_roles = collect_rule_roles(rule);
            let effective_roles: Vec<&str> = if explicit_roles.is_empty() {
                all_policy_roles.iter().map(String::as_str).collect()
            } else {
                explicit_roles.iter().map(String::as_str).collect()
            };
            let sod = rule_has_sod(set, rule, v2_actor_props);
            let mut rule_has_transition = false;
            for action_id in &rule.actions {
                if let Some(types) = create_actions.get(action_id) {
                    for ty in types {
                        for role in &effective_roles {
                            if seen_create_grant.insert(((*role).to_owned(), ty.clone())) {
                                push_fact(facts, "create_grant", vec![s(role), s(ty)]);
                            }
                        }
                    }
                }
                if let Some(transitions) = transition_actions.get(action_id) {
                    rule_has_transition = true;
                    for (ty, lc, tr) in transitions {
                        for role in &effective_roles {
                            push_fact(
                                facts,
                                "transition_grant",
                                vec![s(&rule_key), s(role), s(action_id), s(ty), s(lc), s(tr)],
                            );
                        }
                    }
                }
            }
            if sod && rule_has_transition {
                push_fact(facts, "rule_has_sod", vec![s(&rule_key)]);
            }
        }
    }
}

fn sod_reachability_program() -> Program {
    Program {
        version: norn_datalog::Version::V1,
        predicates: vec![
            pred("protected_creator", 1, RelationKind::Input),
            pred("sensitive_state", 3, RelationKind::Input),
            pred("transition_edge", 5, RelationKind::Input),
            pred("transition_action", 4, RelationKind::Input),
            pred("action_independent", 1, RelationKind::Input),
            pred("action_has_sod", 1, RelationKind::Input),
            pred("action_transition_sod", 4, RelationKind::Input),
            pred("rule_has_sod", 1, RelationKind::Input),
            pred("create_grant", 2, RelationKind::Input),
            pred("transition_grant", 6, RelationKind::Input),
            pred("transition_target", 4, RelationKind::Input),
            pred("uses_receipt", 1, RelationKind::Input),
            pred("transition_has_action", 3, RelationKind::Derived),
            pred("edge_without_sod", 4, RelationKind::Derived),
            pred("reaches_sensitive_without_sod", 3, RelationKind::Derived),
            pred("self_ratifiable", 4, RelationKind::Derived),
        ],
        rules: vec![
            Rule {
                id: "transition_has_action_rule".to_owned(),
                mode: Mode::Entailment,
                head: atom("transition_has_action", &["T", "L", "Tr"]),
                body: vec![Literal::Positive(atom(
                    "transition_action",
                    &["A", "T", "L", "Tr"],
                ))],
            },
            Rule {
                id: "edge_without_sod_by_action".to_owned(),
                mode: Mode::Entailment,
                head: atom("edge_without_sod", &["T", "L", "S1", "S2"]),
                body: vec![
                    Literal::Positive(atom("transition_edge", &["T", "L", "Tr", "S1", "S2"])),
                    Literal::Positive(atom("transition_action", &["A", "T", "L", "Tr"])),
                    Literal::Negative(atom("action_has_sod", &["A"])),
                    Literal::Negative(atom("action_transition_sod", &["A", "T", "L", "Tr"])),
                ],
            },
            Rule {
                id: "edge_without_sod_auto".to_owned(),
                mode: Mode::Entailment,
                head: atom("edge_without_sod", &["T", "L", "S1", "S2"]),
                body: vec![
                    Literal::Positive(atom("transition_edge", &["T", "L", "Tr", "S1", "S2"])),
                    Literal::Negative(atom("transition_has_action", &["T", "L", "Tr"])),
                ],
            },
            Rule {
                id: "reach_base".to_owned(),
                mode: Mode::Entailment,
                head: atom("reaches_sensitive_without_sod", &["T", "L", "S"]),
                body: vec![Literal::Positive(atom("sensitive_state", &["T", "L", "S"]))],
            },
            Rule {
                id: "reach_step".to_owned(),
                mode: Mode::Entailment,
                head: atom("reaches_sensitive_without_sod", &["T", "L", "S1"]),
                body: vec![
                    Literal::Positive(atom("edge_without_sod", &["T", "L", "S1", "S2"])),
                    Literal::Positive(atom("reaches_sensitive_without_sod", &["T", "L", "S2"])),
                ],
            },
            Rule {
                id: "self_ratifiable_rule".to_owned(),
                mode: Mode::Validation,
                head: atom("self_ratifiable", &["R", "A", "T", "Tr"]),
                body: vec![
                    Literal::Positive(atom("protected_creator", &["T"])),
                    Literal::Positive(atom("create_grant", &["R", "T"])),
                    Literal::Positive(atom(
                        "transition_grant",
                        &["RuleKey", "R", "A", "T", "L", "Tr"],
                    )),
                    Literal::Positive(atom("transition_target", &["T", "L", "Tr", "S"])),
                    Literal::Positive(atom("reaches_sensitive_without_sod", &["T", "L", "S"])),
                    Literal::Negative(atom("action_independent", &["A"])),
                    Literal::Negative(atom("action_transition_sod", &["A", "T", "L", "Tr"])),
                    Literal::Negative(atom("rule_has_sod", &["RuleKey"])),
                    Literal::Negative(atom("uses_receipt", &["A"])),
                ],
            },
        ],
    }
}

/// Admission rejects duplicate IDs separately. Standalone analysis still
/// reports possible paths but cannot share an action's protections by ID.
fn ambiguous_actions(set: &ExtractedSet) -> BTreeSet<&str> {
    let mut ids = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for action in &set.actions {
        if !ids.insert(action.action_id.as_str()) {
            duplicates.insert(action.action_id.as_str());
        }
    }
    duplicates
}

pub(super) fn run_sod_reachability(
    set: &ExtractedSet,
    eval_errors: &mut Vec<String>,
) -> Vec<SelfRatifiableFinding> {
    let program = sod_reachability_program();
    let facts = collect_sod_facts(set);
    let eval = match evaluate(&program, &facts, Budget::default(), ExecBudget::default()) {
        Ok(eval) => eval,
        Err(err) => {
            eval_errors.push(format!("sod_reachability: {err:?}"));
            return Vec::new();
        }
    };
    let mut out: Vec<SelfRatifiableFinding> = eval
        .relations
        .into_iter()
        .find(|rel| rel.predicate == "self_ratifiable")
        .into_iter()
        .flat_map(|rel| rel.tuples)
        .filter_map(|tuple| match tuple.as_slice() {
            [r, a, t, tr] => Some(SelfRatifiableFinding {
                role: as_str(r).to_owned(),
                action_id: as_str(a).to_owned(),
                object_type: as_str(t).to_owned(),
                transition_id: as_str(tr).to_owned(),
            }),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}
