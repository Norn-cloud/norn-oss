//! Recursive lifecycle separation-of-duties (`SoD`) Datalog check for `RED-TEAM-1`.

mod v2;

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::Facts;
use norn_ir::access::{AccessCondition, AccessRule, ResourceCompareOp, ResourceOperand};
use norn_ir::{ActionEffectProgram, ActionRoot, UpsertWriteMode, WriteChange};

use super::{
    RedTeamIndex, SelfRatifiableFinding, TypeInfo, action_v2_accepts_receipt, action_v2_decl,
    as_str, collect_tuples, eval_program, is_principal_identity_attr, program_spec, push_strs,
    sensitive_states, v2_bindings, v2_json_array, v2_json_get, v2_json_str,
};

fn v2_host_actor_props<'a>(index: &RedTeamIndex<'a>) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut actor_only: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut caller_written: BTreeSet<(&str, &str)> = BTreeSet::new();
    for action in &index.set.actions {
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
            let used =
                v2_json_get(write, "rule").map_or_default(super::writes::v2_rule_used_params);
            if used.len() == 1 && BTreeSet::contains(&used, v2::HOST_ACTOR_PARAM) {
                actor_only.entry(obj).or_default().insert(prop);
            } else {
                caller_written.insert((obj, prop));
            }
        }
    }
    for (obj, prop) in caller_written {
        if let Some(props) = actor_only.get_mut(obj) {
            props.remove(prop);
        }
    }
    actor_only
}

fn sod_protected_props<'a>(
    info: &TypeInfo<'a>,
    v2_actor_props: &BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> BTreeSet<&'a str> {
    let mut props = info.protected_props.clone();
    for def in &info.ancestors {
        if let Some(host_props) = v2_actor_props.get(def.name.as_str()) {
            props.extend(host_props.iter().copied());
        }
    }
    props
}

fn rule_has_sod<'a>(
    index: &RedTeamIndex<'a>,
    grant: &AccessRule,
    v2_actor_props: &BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> bool {
    let Some(info) = index.types.get(grant.resource_type.as_str()) else {
        return false;
    };
    let protected_props = sod_protected_props(info, v2_actor_props);
    !protected_props.is_empty()
        && grant.all_of.iter().any(|cond| {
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

fn has_v2_actor_tracking(info: &TypeInfo<'_>, tracked_types: &BTreeSet<&str>) -> bool {
    info.ancestors
        .iter()
        .any(|def| BTreeSet::contains(tracked_types, def.name.as_str()))
}

#[derive(Default)]
struct SodActionTables<'a> {
    create_actions: BTreeMap<&'a str, Vec<&'a str>>,
    transition_actions: BTreeMap<&'a str, Vec<(&'a str, &'a str, &'a str)>>,
}

fn collect_sod_entity_facts<'a>(
    index: &RedTeamIndex<'a>,
    v2_actor_props: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    actor_tracked_types: &BTreeSet<&str>,
    facts: &mut Facts,
) {
    for (&type_name, info) in &index.types {
        if !sod_protected_props(info, v2_actor_props).is_empty()
            || has_v2_actor_tracking(info, actor_tracked_types)
        {
            push_strs(facts, "protected_creator", &[type_name]);
        }
        let has_v2 = index.set.entity_v2_extensions.contains_key(type_name);
        for lc in info.lc_by_prop.values() {
            let lc_prop = lc.property.as_str();
            for state in sensitive_states(lc, has_v2) {
                push_strs(facts, "sensitive_state", &[type_name, lc_prop, state]);
            }
            for tr in &lc.transitions {
                let tr_id = tr.id.as_str();
                push_strs(
                    facts,
                    "transition_target",
                    &[type_name, lc_prop, tr_id, &tr.to],
                );
                for from in &tr.from {
                    push_strs(
                        facts,
                        "transition_edge",
                        &[type_name, lc_prop, tr_id, from, &tr.to],
                    );
                }
            }
        }
    }
}

fn collect_v2_sod_action<'a>(
    index: &'a RedTeamIndex<'a>,
    idx: usize,
    action: &'a ActionRoot,
    creators: &v2::V2CreatorAnalysis<'a>,
    tables: &mut SodActionTables<'a>,
    facts: &mut Facts,
) {
    let transitions = index.v2_transitions(idx);
    let v2_action = action_v2_decl(action);
    if v2_action.is_none() && transitions.is_empty() {
        return;
    }
    let aid = action.action_id.as_str();
    let unique = !BTreeSet::contains(&index.ambiguous_actions, aid);
    let guarded = if unique {
        v2::v2_guarded_sod_transitions(
            index,
            action,
            creators.parsed_bindings.get(&idx),
            &creators.immutable_creator_props,
        )
    } else {
        BTreeSet::new()
    };
    if unique && action_v2_accepts_receipt(action) {
        push_strs(facts, "uses_receipt", &[aid]);
    }
    let mut created = BTreeSet::new();
    if let Some(decl) = v2_action {
        for b in v2_bindings(decl) {
            if v2_json_str(b, "mode") == Some("produce")
                && let Some(ot) = v2_json_str(b, "objectType")
            {
                created.insert(ot);
            }
        }
    }
    for w in &action.writes {
        if w.change == WriteChange::Created {
            created.insert(w.entity_kind.as_str());
        }
    }
    if !created.is_empty() {
        tables
            .create_actions
            .entry(aid)
            .or_default()
            .extend(created);
    }
    for (ot, lc_prop, tr_id) in transitions {
        let key = (ot.as_str(), lc_prop.as_str(), tr_id.as_str());
        if BTreeSet::contains(&guarded, &key) {
            push_strs(facts, "action_transition_sod", &[aid, ot, lc_prop, tr_id]);
        }
        push_strs(facts, "transition_action", &[aid, ot, lc_prop, tr_id]);
        tables.transition_actions.entry(aid).or_default().push(key);
    }
}

fn collect_sod_action_facts<'a>(
    index: &'a RedTeamIndex<'a>,
    v2_actor_props: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    creators: &v2::V2CreatorAnalysis<'a>,
    facts: &mut Facts,
) -> SodActionTables<'a> {
    let mut grants = BTreeMap::<&str, (usize, usize)>::new();
    for rule in index.set.policies.iter().flat_map(|p| &p.rules) {
        let sod = rule_has_sod(index, rule, v2_actor_props);
        for action_id in &rule.actions {
            let e = grants.entry(action_id.as_str()).or_default();
            e.0 = e.0.saturating_add(1);
            e.1 = e.1.saturating_add(usize::from(sod));
        }
    }
    let mut tables = SodActionTables::default();
    for (idx, action) in index.set.actions.iter().enumerate() {
        let aid = action.action_id.as_str();
        let unique = !BTreeSet::contains(&index.ambiguous_actions, aid);
        let universal_sod = grants
            .get(aid)
            .is_some_and(|&(total, with_sod)| total > 0 && total == with_sod);
        if unique && !action.independent_of.is_empty() {
            push_strs(facts, "action_independent", &[aid]);
        }
        if unique && (!action.independent_of.is_empty() || universal_sod) {
            push_strs(facts, "action_has_sod", &[aid]);
        }
        match &action.effect_program {
            Some(ActionEffectProgram::UpsertInputObject {
                object_kind,
                write_mode: UpsertWriteMode::CreateOnly | UpsertWriteMode::Upsert,
                ..
            }) => tables
                .create_actions
                .entry(aid)
                .or_default()
                .push(object_kind),
            Some(ActionEffectProgram::FireTransition {
                object_kind,
                lifecycle,
                transition,
                accept_receipt,
                ..
            }) => {
                if unique && accept_receipt.is_some() {
                    push_strs(facts, "uses_receipt", &[aid]);
                }
                push_strs(
                    facts,
                    "transition_action",
                    &[aid, object_kind, lifecycle.as_str(), transition.as_str()],
                );
                tables.transition_actions.entry(aid).or_default().push((
                    object_kind.as_str(),
                    lifecycle.as_str(),
                    transition.as_str(),
                ));
            }
            Some(
                ActionEffectProgram::UpsertInputObject {
                    write_mode: UpsertWriteMode::UpdateOnly | UpsertWriteMode::DraftOnly { .. },
                    ..
                }
                | ActionEffectProgram::MutateParentWithRows { .. },
            ) => {}
            None => collect_v2_sod_action(index, idx, action, creators, &mut tables, facts),
        }
    }
    tables
}

fn collect_sod_policy_facts<'a>(
    index: &'a RedTeamIndex<'a>,
    v2_actor_props: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    tables: &SodActionTables<'a>,
    facts: &mut Facts,
) {
    let mut seen_create = BTreeSet::<(&str, &str)>::new();
    for policy in &index.set.policies {
        for (idx, rule) in policy.rules.iter().enumerate() {
            let rule_key = format!("{}#{}#{}", policy.policy_id, rule.rule_id, idx);
            let roles = index.effective_roles(rule);
            let sod = rule_has_sod(index, rule, v2_actor_props);
            let mut has_transition = false;
            for action_id in &rule.actions {
                if let Some(types) = tables.create_actions.get(action_id.as_str()) {
                    for &ty in types {
                        for &role in &roles {
                            if seen_create.insert((role, ty)) {
                                push_strs(facts, "create_grant", &[role, ty]);
                            }
                        }
                    }
                }
                if let Some(transitions) = tables.transition_actions.get(action_id.as_str()) {
                    has_transition = true;
                    for &(ty, lc, tr) in transitions {
                        for &role in &roles {
                            push_strs(
                                facts,
                                "transition_grant",
                                &[&rule_key, role, action_id, ty, lc, tr],
                            );
                        }
                    }
                }
            }
            if sod && has_transition {
                push_strs(facts, "rule_has_sod", &[&rule_key]);
            }
        }
    }
}

pub(super) fn run_sod_reachability(
    index: &RedTeamIndex<'_>,
    eval_errors: &mut Vec<String>,
) -> Vec<SelfRatifiableFinding> {
    let v2_actor_props = v2_host_actor_props(index);
    let creators = v2::analyze_v2_creators(index);
    let mut facts = Facts::new();
    collect_sod_entity_facts(
        index,
        &v2_actor_props,
        &creators.actor_tracked_types,
        &mut facts,
    );
    let tables = collect_sod_action_facts(index, &v2_actor_props, &creators, &mut facts);
    collect_sod_policy_facts(index, &v2_actor_props, &tables, &mut facts);

    let program = program_spec(
        "protected_creator/1 sensitive_state/3 transition_edge/5 transition_action/4 action_independent/1 action_has_sod/1 action_transition_sod/4 rule_has_sod/1 create_grant/2 transition_grant/6 transition_target/4 uses_receipt/1",
        "transition_has_action/3 edge_without_sod/4 reaches_sensitive_without_sod/3 self_ratifiable/4",
        "transition_has_action_rule: transition_has_action(T,L,Tr) :- transition_action(A,T,L,Tr)
         edge_without_sod_by_action: edge_without_sod(T,L,S1,S2) :- transition_edge(T,L,Tr,S1,S2), transition_action(A,T,L,Tr), !action_has_sod(A), !action_transition_sod(A,T,L,Tr)
         edge_without_sod_auto: edge_without_sod(T,L,S1,S2) :- transition_edge(T,L,Tr,S1,S2), !transition_has_action(T,L,Tr)
         reach_base: reaches_sensitive_without_sod(T,L,S) :- sensitive_state(T,L,S)
         reach_step: reaches_sensitive_without_sod(T,L,S1) :- edge_without_sod(T,L,S1,S2), reaches_sensitive_without_sod(T,L,S2)
         self_ratifiable_rule: ?self_ratifiable(R,A,T,Tr) :- protected_creator(T), create_grant(R,T), transition_grant(RuleKey,R,A,T,L,Tr), transition_target(T,L,Tr,S), reaches_sensitive_without_sod(T,L,S), !action_independent(A), !action_transition_sod(A,T,L,Tr), !rule_has_sod(RuleKey), !uses_receipt(A)",
    );
    let Some(eval) = eval_program("sod_reachability", &program, &facts, eval_errors) else {
        return Vec::new();
    };
    collect_tuples(&eval, "self_ratifiable", |tuple| match tuple {
        [r, a, t, tr] => Some(SelfRatifiableFinding {
            role: as_str(r).to_owned(),
            action_id: as_str(a).to_owned(),
            object_type: as_str(t).to_owned(),
            transition_id: as_str(tr).to_owned(),
        }),
        _ => None,
    })
}
