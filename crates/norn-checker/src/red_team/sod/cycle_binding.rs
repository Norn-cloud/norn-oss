use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::Keyed as _;
use norn_ir::{ActionEffectProgram, ActionRoot, ConsumptionMode, Lifecycle};

use super::super::{
    ExtractedSet, action_v2_decl, action_v2_ext, v2_action_transitions, v2_json_array, v2_json_get,
    v2_json_str, v2_written_enum_state,
};
use super::emergency_stop::SodRejection;
use super::term_immutability::{
    TermContext, collect_v2_mutating_bindings, non_v2_action_may_mutate_prop, unproven,
    v2_owned_rows_may_mutate, violation,
};
use super::v2_creators::{
    ParsedBindings, V2BindingMode, decode_v3_rule, is_pure_v2_action, parse_v2_bindings,
    v2_core_env,
};
use super::v2_guard::matching_lifecycle_transitions;
use super::v2_predicates::is_strictly_incrementing_int_write;

pub(super) struct ApprovalGraph {
    pub(super) unapproved_reachable: BTreeMap<String, Vec<String>>,
    pub(super) post_approval_states: BTreeSet<String>,
    pub(super) reopen_edge: Option<(String, String, String)>,
}

pub(super) fn build_approval_graph(
    set: &ExtractedSet,
    object_type: &str,
    lc: &Lifecycle,
    valid_approvals: &BTreeSet<(String, String)>,
    revision_bound: bool,
) -> Result<ApprovalGraph, SodRejection> {
    let lc_prop = lc.property.as_str();
    let tr_ids: BTreeMap<&str, &str> = lc
        .transitions
        .iter()
        .map(|t| (t.id.as_str(), t.id.as_str()))
        .keyed();
    let mut actions_per_tr: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for act in &set.actions {
        for tr_id in action_transitions_on(set, act, object_type, lc_prop) {
            if let Some(&canonical_tr_id) = tr_ids.get(tr_id.as_str()) {
                actions_per_tr
                    .entry(canonical_tr_id)
                    .or_default()
                    .push(act.action_id.as_str());
            }
        }
    }
    let mut non_gate_out: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    let mut gate_edges: Vec<(&str, &str, &str)> = Vec::new();
    for tr in &lc.transitions {
        let tr_id = tr.id.as_str();
        let acts = actions_per_tr.get(tr_id).map_or(&[][..], Vec::as_slice);
        if acts.is_empty() {
            for from in &tr.from {
                non_gate_out
                    .entry(from.as_str())
                    .or_default()
                    .push((tr.to.as_str(), tr_id));
            }
            continue;
        }
        for &act_id in acts {
            let is_gate =
                BTreeSet::contains(valid_approvals, &(act_id.to_owned(), tr_id.to_owned()));
            for from in &tr.from {
                if is_gate {
                    gate_edges.push((from.as_str(), tr.to.as_str(), tr_id));
                } else {
                    non_gate_out
                        .entry(from.as_str())
                        .or_default()
                        .push((tr.to.as_str(), tr_id));
                }
            }
        }
    }
    let mut all_out = non_gate_out.clone();
    for &(from, to, tr_id) in &gate_edges {
        all_out.entry(from).or_default().push((to, tr_id));
    }
    let reachable_from_init = bfs_paths(&lc.initial, &all_out);
    let mut seeds = lc.initial.clone();
    if revision_bound {
        seeds.extend(
            gate_edges
                .iter()
                .filter(|(from, _, _)| reachable_from_init.contains_key(*from))
                .map(|(from, _, _)| (*from).to_owned()),
        );
    }
    let unapproved_reachable = bfs_paths(&seeds, &non_gate_out);
    let entry_states: Vec<String> = gate_edges
        .iter()
        .filter(|(from, _, _)| reachable_from_init.contains_key(*from))
        .map(|(_, to, _)| (*to).to_owned())
        .collect();
    if entry_states.is_empty() {
        return Err(unproven(format!(
            "no reachable independent approval transition exists on `{object_type}.{lc_prop}`"
        )));
    }
    let post_map = bfs_paths(&entry_states, &non_gate_out);
    let post_approval_states: BTreeSet<String> = post_map.keys().cloned().collect();
    let reopen_edge = find_reopen_or_cycle(&post_approval_states, &unapproved_reachable, &all_out);
    Ok(ApprovalGraph {
        unapproved_reachable,
        post_approval_states,
        reopen_edge,
    })
}

fn bfs_paths(
    seeds: &[String],
    out: &BTreeMap<&str, Vec<(&str, &str)>>,
) -> BTreeMap<String, Vec<String>> {
    let mut paths: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut queue = VecDeque::new();
    for seed in seeds {
        if !paths.contains_key(seed) {
            paths.insert(seed.clone(), vec![seed.clone()]);
            queue.push_back(seed.as_str());
        }
    }
    while let Some(cur) = queue.pop_front() {
        let Some(cur_path) = paths.get(cur).cloned() else {
            continue;
        };
        for &(next, _) in out.get(cur).into_iter().flatten() {
            if !paths.contains_key(next) {
                let mut next_path = cur_path.clone();
                next_path.push(next.to_owned());
                paths.insert(next.to_owned(), next_path);
                queue.push_back(next);
            }
        }
    }
    paths
}

fn find_reopen_or_cycle(
    post_states: &BTreeSet<String>,
    unapproved: &BTreeMap<String, Vec<String>>,
    all_out: &BTreeMap<&str, Vec<(&str, &str)>>,
) -> Option<(String, String, String)> {
    for st in post_states {
        for &(next, tr_id) in all_out.get(st.as_str()).into_iter().flatten() {
            if unapproved.contains_key(next) {
                return Some((st.clone(), next.to_owned(), tr_id.to_owned()));
            }
            if BTreeSet::contains(post_states, next) && can_reach(next, st.as_str(), all_out) {
                return Some((st.clone(), next.to_owned(), tr_id.to_owned()));
            }
        }
    }
    None
}

fn can_reach(start: &str, goal: &str, out: &BTreeMap<&str, Vec<(&str, &str)>>) -> bool {
    let mut visited = BTreeSet::from([start]);
    let mut queue = VecDeque::from([start]);
    while let Some(cur) = queue.pop_front() {
        if cur == goal {
            return true;
        }
        for &(next, _) in out.get(cur).into_iter().flatten() {
            if visited.insert(next) {
                queue.push_back(next);
            }
        }
    }
    false
}

pub(super) fn lifecycle_has_cycle(lc: &Lifecycle) -> bool {
    let mut out: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for tr in &lc.transitions {
        for from in &tr.from {
            out.entry(from.as_str())
                .or_default()
                .push((tr.to.as_str(), tr.id.as_str()));
        }
    }
    out.keys().any(|&st| {
        out.get(st)
            .into_iter()
            .flatten()
            .any(|&(next, _)| can_reach(next, st, &out))
    })
}

pub(super) fn approval_is_single_use(
    set: &ExtractedSet,
    action: &ActionRoot,
    app_ty_def: &norn_ir::ObjectTypeDef,
    app_lc: &Lifecycle,
    approval_binding: &str,
    required_app_states: &BTreeSet<String>,
) -> bool {
    if let Some(v2_action) = is_pure_v2_action(action) {
        let parsed = parse_v2_bindings(v2_action);
        if parsed.malformed {
            return false;
        }
        if parsed
            .by_name
            .get(approval_binding)
            .is_some_and(|b| b.mode == V2BindingMode::Consume)
            && matches!(
                app_ty_def.consumption,
                ConsumptionMode::Affine | ConsumptionMode::Linear
            )
        {
            return true;
        }
    }
    let Some(trs) = action_transitions_for_binding(
        set,
        action,
        app_ty_def.name.as_str(),
        app_lc.property.as_str(),
        approval_binding,
    ) else {
        return false;
    };
    if trs.is_empty() {
        return false;
    }
    let tr_by_id: BTreeMap<&str, &norn_ir::Transition> = app_lc
        .transitions
        .iter()
        .map(|t| (t.id.as_str(), t))
        .keyed();
    let states_with_outgoing: BTreeSet<&str> = app_lc
        .transitions
        .iter()
        .flat_map(|t| t.from.iter().map(String::as_str))
        .collect();
    trs.iter().all(|tr_id| {
        tr_by_id.get(tr_id.as_str()).is_some_and(|t| {
            !BTreeSet::contains(required_app_states, t.to.as_str())
                && !BTreeSet::contains(&states_with_outgoing, t.to.as_str())
        })
    })
}

fn revision_boundaries<'a>(
    lc: &'a Lifecycle,
    graph: &ApprovalGraph,
) -> Result<BTreeSet<&'a str>, SodRejection> {
    let mut approved_out = BTreeMap::<&str, Vec<(&str, &str)>>::new();
    let mut boundaries = BTreeSet::new();
    let approved = |state: &str| {
        graph.post_approval_states.contains(state)
            && !graph.unapproved_reachable.contains_key(state)
    };
    for tr in &lc.transitions {
        for from in &tr.from {
            if !approved(from) {
                continue;
            }
            if graph.unapproved_reachable.contains_key(&tr.to) {
                if !tr.from.iter().all(|s| approved(s)) {
                    return Err(unproven(format!(
                        "mixed approval sources for reopen transition `{}`",
                        tr.id.as_str()
                    )));
                }
                boundaries.insert(tr.id.as_str());
            } else if approved(&tr.to) {
                approved_out
                    .entry(from.as_str())
                    .or_default()
                    .push((tr.to.as_str(), tr.id.as_str()));
            } else {
                return Err(unproven(format!(
                    "unknown approval region after `{}`",
                    tr.id.as_str()
                )));
            }
        }
    }
    if boundaries.is_empty()
        || approved_out.iter().any(|(from, edges)| {
            edges
                .iter()
                .any(|(to, _)| can_reach(to, from, &approved_out))
        })
    {
        return Err(violation(
            "reopened cycle without a fresh approval boundary".to_owned(),
        ));
    }
    Ok(boundaries)
}

pub(super) fn verify_cycle_field_monotonicity(
    ctx: &TermContext<'_>,
    object_type: &str,
    lc: &Lifecycle,
    cycle_prop: &str,
    approval: Option<&ApprovalGraph>,
) -> Result<(), SodRejection> {
    let related = ctx.related.get(object_type);
    let is_related =
        |kind: &str| kind == object_type || related.is_some_and(|s| BTreeSet::contains(s, kind));
    if ctx
        .v2_creators
        .observed_poisoned_types
        .iter()
        .any(|ty| is_related(ty))
    {
        return Err(unproven(format!(
            "resource `{object_type}` is subject to observed/mapping writers; `{cycle_prop}` monotonicity is unproven"
        )));
    }
    let mut out: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for tr in &lc.transitions {
        for from in &tr.from {
            out.entry(from.as_str())
                .or_default()
                .push((tr.to.as_str(), tr.id.as_str()));
        }
    }
    let cycle_trs: BTreeSet<&str> = if let Some(graph) = approval {
        revision_boundaries(lc, graph)?
    } else {
        lc.transitions
            .iter()
            .filter(|tr| transition_is_in_cycle(tr, &out))
            .map(|tr| tr.id.as_str())
            .collect()
    };
    let mut covered_cycle_trs: BTreeSet<String> = BTreeSet::new();
    for act in &ctx.set.actions {
        if BTreeSet::contains(ctx.ambiguous, act.action_id.as_str()) {
            return Err(unproven(format!(
                "ambiguous action `{}` prevents proving `{object_type}.{cycle_prop}` monotonicity",
                act.action_id
            )));
        }
        if let Some(v2_action) = is_pure_v2_action(act) {
            check_v2_action_cycle_monotonicity(
                ctx.set,
                act,
                v2_action,
                (object_type, lc.property.as_str(), cycle_prop),
                &is_related,
                &cycle_trs,
                &mut covered_cycle_trs,
            )?;
        } else {
            if non_v2_action_may_mutate_prop(act, cycle_prop, &is_related)
                || action_v2_decl(act).is_some()
            {
                return Err(violation(format!(
                    "non-v2 action `{}` can mutate `{object_type}.{cycle_prop}` without proven monotonic increment",
                    act.action_id
                )));
            }
            for tr_id in action_transitions_on(ctx.set, act, object_type, lc.property.as_str()) {
                if BTreeSet::contains(&cycle_trs, tr_id.as_str()) {
                    return Err(violation(format!(
                        "reopened cycle transition `{tr_id}` via non-v2 action `{}` cannot prove strictly incrementing `{cycle_prop}`",
                        act.action_id
                    )));
                }
            }
        }
    }
    for tr_id in cycle_trs {
        if !BTreeSet::contains(&covered_cycle_trs, tr_id) {
            return Err(violation(format!(
                "reopened cycle edge `{tr_id}` on `{object_type}` has no verified cycle-incrementing action"
            )));
        }
    }
    Ok(())
}

fn check_v2_action_cycle_monotonicity(
    set: &ExtractedSet,
    act: &ActionRoot,
    v2_action: &norn_ir::JsonValue,
    target: (&str, &str, &str),
    is_related: &dyn Fn(&str) -> bool,
    cycle_trs: &BTreeSet<&str>,
    covered_cycle_trs: &mut BTreeSet<String>,
) -> Result<(), SodRejection> {
    let (object_type, lc_prop, cycle_prop) = target;
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return Err(unproven(format!(
            "malformed action `{}` prevents proving `{object_type}.{cycle_prop}` monotonicity",
            act.action_id
        )));
    }
    if v2_owned_rows_may_mutate(v2_action, is_related) {
        return Err(violation(format!(
            "ownedRows replacement in `{}` can tamper with `{object_type}.{cycle_prop}`",
            act.action_id
        )));
    }
    let mutating = collect_v2_mutating_bindings(act, v2_action, &parsed, cycle_prop, is_related)?;
    let Some(by_binding) =
        v2_binding_transitions_on(set, act, v2_action, &parsed, object_type, lc_prop)
    else {
        return Err(unproven(format!(
            "unaligned lifecycle write in `{}` prevents proving `{object_type}.{cycle_prop}` monotonicity",
            act.action_id
        )));
    };
    let mut cycle_bindings: BTreeSet<&str> = BTreeSet::new();
    for (b_name, trs) in &by_binding {
        for tr_id in trs {
            if BTreeSet::contains(cycle_trs, tr_id.as_str()) {
                if trs.len() != 1 {
                    return Err(unproven(format!(
                        "ambiguous cycle transition in `{}`",
                        act.action_id
                    )));
                }
                cycle_bindings.insert(b_name.as_str());
                covered_cycle_trs.insert(tr_id.clone());
            }
        }
    }
    if mutating.is_empty() && cycle_bindings.is_empty() {
        return Ok(());
    }
    for &b_name in &mutating {
        if !BTreeSet::contains(&cycle_bindings, b_name) {
            return Err(violation(format!(
                "action `{}` mutates `{object_type}.{cycle_prop}` outside a cycle-reopening transition",
                act.action_id
            )));
        }
    }
    let env = v2_core_env(&parsed);
    for &b_name in &cycle_bindings {
        if !binding_only_strictly_increments_cycle(
            act,
            v2_action,
            &parsed,
            &env,
            b_name,
            object_type,
            cycle_prop,
        ) {
            return Err(violation(format!(
                "reopened cycle action `{}` does not strictly increment `{object_type}.{cycle_prop}` on transitioned binding `{b_name}`",
                act.action_id
            )));
        }
    }
    Ok(())
}

fn transition_is_in_cycle(
    tr: &norn_ir::Transition,
    out: &BTreeMap<&str, Vec<(&str, &str)>>,
) -> bool {
    tr.from
        .iter()
        .any(|from| can_reach(tr.to.as_str(), from.as_str(), out))
}

fn binding_only_strictly_increments_cycle(
    act: &ActionRoot,
    v2_action: &norn_ir::JsonValue,
    parsed: &ParsedBindings,
    env: &norn_core::CoreEnv,
    binding: &str,
    object_type: &str,
    cycle_prop: &str,
) -> bool {
    for transfer in v2_json_array(v2_action, "transfers") {
        if v2_json_str(transfer, "property") == Some(cycle_prop)
            && (v2_json_str(transfer, "from") == Some(binding)
                || v2_json_str(transfer, "to") == Some(binding))
        {
            return false;
        }
    }
    for receipt in [
        v2_json_get(v2_action, "acceptReceipt"),
        action_v2_ext(act).and_then(|e| v2_json_get(e, "acceptReceipt")),
    ]
    .into_iter()
    .flatten()
    {
        if v2_json_str(receipt, "binding") == Some(binding)
            && (v2_json_str(receipt, "digestProperty") == Some(cycle_prop)
                || v2_json_get(receipt, "resultBindings")
                    .and_then(norn_ir::JsonValue::as_object)
                    .is_some_and(|m| m.contains_key(cycle_prop)))
        {
            return false;
        }
    }
    let mut inc_count = 0usize;
    for write in v2_json_array(v2_action, "writes") {
        if v2_json_str(write, "binding") != Some(binding)
            || v2_json_str(write, "property") != Some(cycle_prop)
        {
            continue;
        }
        if v2_json_str(write, "objectType") != Some(object_type) {
            return false;
        }
        let Some(rule) = v2_json_get(write, "rule").and_then(decode_v3_rule) else {
            return false;
        };
        if !is_strictly_incrementing_int_write(&rule, parsed, env, binding, cycle_prop) {
            return false;
        }
        inc_count = inc_count.saturating_add(1);
    }
    inc_count == 1
}

pub(super) fn action_transitions_for_binding(
    set: &ExtractedSet,
    action: &ActionRoot,
    object_type: &str,
    lc_prop: &str,
    expected_binding: &str,
) -> Option<Vec<String>> {
    if let Some(program) = &action.effect_program {
        return match program {
            ActionEffectProgram::FireTransition {
                object_kind,
                lifecycle,
                transition,
                ..
            } if object_kind == object_type && lifecycle.as_str() == lc_prop => {
                Some(vec![transition.as_str().to_owned()])
            }
            ActionEffectProgram::FireTransition { .. }
            | ActionEffectProgram::UpsertInputObject { .. }
            | ActionEffectProgram::MutateParentWithRows { .. } => Some(Vec::new()),
        };
    }
    let v2_action = is_pure_v2_action(action)?;
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return None;
    }
    let mut by_binding =
        v2_binding_transitions_on(set, action, v2_action, &parsed, object_type, lc_prop)?;
    if by_binding.keys().any(|b| b != expected_binding) {
        return None;
    }
    Some(
        by_binding
            .remove(expected_binding)
            .map_or_default(|s| s.into_iter().collect()),
    )
}

pub(super) fn v2_binding_transitions_on(
    set: &ExtractedSet,
    action: &ActionRoot,
    v2_action: &norn_ir::JsonValue,
    parsed: &ParsedBindings,
    object_type: &str,
    lc_prop: &str,
) -> Option<BTreeMap<String, BTreeSet<String>>> {
    for container in [Some(v2_action), action_v2_ext(action)]
        .into_iter()
        .flatten()
    {
        for tr in v2_json_array(container, "stateTransitions") {
            let obj = v2_json_str(tr, "objectType").or_else(|| v2_json_str(tr, "objectKind"))?;
            let prop = v2_json_str(tr, "lifecycle")
                .or_else(|| v2_json_str(tr, "property"))
                .unwrap_or("status");
            if obj == object_type && prop == lc_prop {
                return None;
            }
        }
    }
    let action_local = action
        .action_id
        .rsplit_once('.')
        .map_or(action.action_id.as_str(), |(_, local)| local);
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for write in v2_json_array(v2_action, "writes") {
        let prop = v2_json_str(write, "property")?;
        if prop != lc_prop {
            continue;
        }
        let binding_name = v2_json_str(write, "binding")?;
        let binding = parsed.by_name.get(binding_name)?;
        let write_obj = v2_json_str(write, "objectType");
        if binding.mode == V2BindingMode::Produce {
            if write_obj.is_some_and(|obj| obj != binding.object_type) {
                return None;
            }
            continue;
        }
        if binding.object_type != object_type && write_obj != Some(object_type) {
            continue;
        }
        if binding.object_type != object_type || write_obj != Some(object_type) {
            return None;
        }
        let target_state = v2_json_get(write, "rule").and_then(v2_written_enum_state);
        for tr_id in
            matching_lifecycle_transitions(set, object_type, lc_prop, target_state, action_local)
        {
            out.entry(binding_name.to_owned())
                .or_default()
                .insert(tr_id);
        }
    }
    Some(out)
}

pub(super) fn action_transitions_on(
    set: &ExtractedSet,
    action: &ActionRoot,
    object_type: &str,
    lc_prop: &str,
) -> Vec<String> {
    match &action.effect_program {
        Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            ..
        }) if object_kind == object_type && lifecycle.as_str() == lc_prop => {
            vec![transition.as_str().to_owned()]
        }
        Some(_) => Vec::new(),
        None => v2_action_transitions(set, action)
            .into_iter()
            .filter(|(ty, prop, _)| ty == object_type && prop == lc_prop)
            .map(|(_, _, tr)| tr)
            .collect(),
    }
}
