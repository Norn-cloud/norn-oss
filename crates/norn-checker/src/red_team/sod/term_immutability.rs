//! Term immutability, link immutability, and cycle-bump helpers for `AC2`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{
    ActionEffectProgram, ActionRoot, ConsumptionMode, Lifecycle, SliceKey, UpsertWriteMode,
    WriteChange,
};

use super::super::{
    ExtractedSet, SodClassification, action_v2_ext, effective_object_key_props,
    effective_object_lifecycles, effective_object_properties, effective_protected_props,
    v2_action_transitions, v2_json_array, v2_json_get, v2_json_str,
};
use super::emergency_stop::SodRejection;
use super::v2_creators::{
    V2BindingMode, V2CreatorAnalysis, decode_v3_rule, is_pure_v2_action, parse_v2_bindings,
};
use super::v2_predicates::{is_strictly_incrementing_int_write, v2_required_enum_states};

pub(super) struct TermContext<'a> {
    pub(super) set: &'a ExtractedSet,
    pub(super) ambiguous: &'a BTreeSet<&'a str>,
    pub(super) v2_creators: &'a V2CreatorAnalysis,
    pub(super) related: &'a BTreeMap<String, BTreeSet<String>>,
}

pub(super) struct TermTarget<'a> {
    pub(super) action: &'a str,
    pub(super) resource_type: &'a str,
    pub(super) approval_actions: &'a [String],
    pub(super) immutable_terms: &'a [norn_ir::PropertyId],
}

pub(super) fn check_immutable_terms(
    ctx: &TermContext<'_>,
    target: &TermTarget<'_>,
    ty: &norn_ir::ObjectTypeDef,
    lc: &Lifecycle,
    pre_approval_states: &BTreeMap<String, Vec<String>>,
    allow_pre_approval_edits: bool,
) -> Result<(), SodRejection> {
    let all_props = effective_object_properties(ctx.set, ty);
    let stored_names: BTreeSet<&str> = all_props
        .iter()
        .filter(|p| p.computed.is_none())
        .map(|p| p.id.as_str())
        .collect();
    if target.immutable_terms.is_empty() {
        let keys = effective_object_key_props(ctx.set, ty);
        let lcs: BTreeSet<&str> = effective_object_lifecycles(ctx.set, ty)
            .into_iter()
            .map(|l| l.property.as_str())
            .collect();
        let protected = effective_protected_props(ctx.set, ty);
        let creators = ctx
            .v2_creators
            .immutable_creator_props
            .get(ty.name.as_str());
        let has_business_props = stored_names.iter().any(|p| {
            !keys.contains(p)
                && !lcs.contains(p)
                && !protected.contains(p)
                && creators.is_none_or(|c| !c.contains(*p))
        });
        if has_business_props {
            return Err(unproven(format!(
                "priorApproval on `{}` omits `immutableTerms` while `{}` carries stored business properties",
                target.action, target.resource_type
            )));
        }
        return Ok(());
    }
    for term in target.immutable_terms {
        if !BTreeSet::contains(&stored_names, term.as_str()) {
            return Err(unproven(format!(
                "declared immutableTerm `{}` is not a stored property of `{}`",
                term.as_str(),
                target.resource_type
            )));
        }
        check_prop_immutable_post_approval(
            ctx,
            target,
            lc.property.as_str(),
            term.as_str(),
            pre_approval_states,
            allow_pre_approval_edits,
        )?;
    }
    Ok(())
}

pub(super) fn check_prop_immutable_post_approval(
    ctx: &TermContext<'_>,
    target: &TermTarget<'_>,
    lc_prop: &str,
    term: &str,
    pre_approval_states: &BTreeMap<String, Vec<String>>,
    allow_pre_approval_edits: bool,
) -> Result<(), SodRejection> {
    let related = ctx.related.get(target.resource_type);
    let is_related =
        |kind: &str| kind == target.resource_type || related.is_some_and(|set| set.contains(kind));
    for act in &ctx.set.actions {
        if let Some(v2_action) = is_pure_v2_action(act) {
            if BTreeSet::contains(ctx.ambiguous, act.action_id.as_str()) {
                return Err(unproven(format!(
                    "ambiguous action `{}` prevents proving immutability of `{}.{term}`",
                    act.action_id, target.resource_type
                )));
            }
            let parsed = parse_v2_bindings(v2_action);
            if parsed.malformed {
                return Err(unproven(format!(
                    "malformed action `{}` prevents proving immutability of `{}.{term}`",
                    act.action_id, target.resource_type
                )));
            }
            check_v2_action_term_writes(
                act,
                v2_action,
                &parsed,
                target,
                (lc_prop, term),
                (&is_related, pre_approval_states, allow_pre_approval_edits),
            )?;
        } else if non_v2_action_may_mutate_prop(act, term, &is_related) {
            return Err(violation(format!(
                "post-approval term mutation possible: action `{}` can mutate `{}.{term}`",
                act.action_id, target.resource_type
            )));
        }
    }
    Ok(())
}

fn check_v2_action_term_writes(
    act: &ActionRoot,
    v2_action: &norn_ir::JsonValue,
    parsed: &super::v2_creators::ParsedBindings,
    target: &TermTarget<'_>,
    field: (&str, &str),
    check: (&dyn Fn(&str) -> bool, &BTreeMap<String, Vec<String>>, bool),
) -> Result<(), SodRejection> {
    let (lc_prop, term) = field;
    let (is_related, pre_approval_states, allow_pre_approval_edits) = check;
    let mut mutating_bindings =
        collect_v2_mutating_bindings(act, v2_action, parsed, term, is_related)?;
    for rows in v2_json_array(v2_action, "ownedRows") {
        if v2_json_str(rows, "childType").is_some_and(is_related) {
            return Err(violation(format!(
                "ownedRows replacement in `{}` can mutate `{}.{term}` post-approval",
                act.action_id, target.resource_type
            )));
        }
    }
    let is_approval_or_cont = act.action_id == target.action
        || target
            .approval_actions
            .iter()
            .any(|id| id == &act.action_id);
    for b_name in std::mem::take(&mut mutating_bindings) {
        if is_approval_or_cont {
            return Err(violation(format!(
                "post-approval term mutation: `{}` mutates bound term `{}.{term}`",
                act.action_id, target.resource_type
            )));
        }
        let restricted_pre = allow_pre_approval_edits
            && v2_required_enum_states(act, b_name, lc_prop).is_some_and(|allowed| {
                !allowed.is_empty() && allowed.iter().all(|s| pre_approval_states.contains_key(s))
            });
        if !restricted_pre {
            return Err(violation(format!(
                "post-approval term mutation possible: `{}` can mutate bound term `{}.{term}` outside pre-approval states",
                act.action_id, target.resource_type
            )));
        }
    }
    Ok(())
}

fn collect_v2_mutating_bindings<'a>(
    act: &ActionRoot,
    v2_action: &'a norn_ir::JsonValue,
    parsed: &super::v2_creators::ParsedBindings,
    term: &str,
    is_related: &dyn Fn(&str) -> bool,
) -> Result<BTreeSet<&'a str>, SodRejection> {
    let mut mutating = BTreeSet::new();
    for write in v2_json_array(v2_action, "writes") {
        let Some(prop) = v2_json_str(write, "property") else {
            return Err(unproven(format!("untyped write in `{}`", act.action_id)));
        };
        if prop != term {
            continue;
        }
        let Some(b_name) = v2_json_str(write, "binding") else {
            return Err(unproven(format!("unbound write in `{}`", act.action_id)));
        };
        let Some(binding) = parsed.by_name.get(b_name) else {
            return Err(unproven(format!(
                "unknown binding `{b_name}` in `{}`",
                act.action_id
            )));
        };
        if binding.mode != V2BindingMode::Produce && is_related(&binding.object_type) {
            mutating.insert(b_name);
        }
    }
    for transfer in v2_json_array(v2_action, "transfers") {
        if v2_json_str(transfer, "property") == Some(term) {
            for side in ["from", "to"] {
                if let Some(b_name) = v2_json_str(transfer, side)
                    && let Some(binding) = parsed.by_name.get(b_name)
                    && is_related(&binding.object_type)
                {
                    mutating.insert(b_name);
                }
            }
        }
    }
    for receipt in [
        v2_json_get(v2_action, "acceptReceipt"),
        action_v2_ext(act).and_then(|e| v2_json_get(e, "acceptReceipt")),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(b_name) = v2_json_str(receipt, "binding")
            && let Some(binding) = parsed.by_name.get(b_name)
            && is_related(&binding.object_type)
            && (v2_json_str(receipt, "digestProperty") == Some(term)
                || v2_json_get(receipt, "resultBindings")
                    .and_then(norn_ir::JsonValue::as_object)
                    .is_some_and(|m| m.contains_key(term)))
        {
            mutating.insert(b_name);
        }
    }
    Ok(mutating)
}

pub(super) fn is_immutable_after_produce(
    ctx: &TermContext<'_>,
    object_type: &str,
    prop: &str,
) -> bool {
    let related = ctx.related.get(object_type);
    let is_related = |kind: &str| kind == object_type || related.is_some_and(|s| s.contains(kind));
    if ctx
        .v2_creators
        .observed_poisoned_types
        .contains(object_type)
    {
        return false;
    }
    for act in &ctx.set.actions {
        if let Some(v2_action) = is_pure_v2_action(act) {
            if BTreeSet::contains(ctx.ambiguous, act.action_id.as_str()) {
                return false;
            }
            let parsed = parse_v2_bindings(v2_action);
            if parsed.malformed {
                return false;
            }
            for write in v2_json_array(v2_action, "writes") {
                if v2_json_str(write, "property") == Some(prop)
                    && v2_json_str(write, "binding")
                        .and_then(|b| parsed.by_name.get(b))
                        .is_some_and(|b| {
                            b.mode != V2BindingMode::Produce && is_related(&b.object_type)
                        })
                {
                    return false;
                }
            }
        } else if non_v2_action_may_mutate_prop(act, prop, &is_related) {
            return false;
        }
    }
    true
}

pub(super) fn slice_link_binds(
    v2_action: &norn_ir::JsonValue,
    from: &str,
    target: &str,
) -> Option<String> {
    for entry in v2_json_array(v2_action, "slice") {
        let Ok(slice) = entry.decode::<norn_ir::SliceDeclaration>() else {
            continue;
        };
        if slice.name == target
            && let SliceKey::Link { from: src, link } = slice.key
            && src == from
        {
            return Some(link);
        }
    }
    None
}

pub(super) fn link_is_mutable(ctx: &TermContext<'_>, object_type: &str, link: &str) -> bool {
    for act in &ctx.set.actions {
        let Some(v2_action) = is_pure_v2_action(act) else {
            if !act.create_links.is_empty() {
                return true;
            }
            continue;
        };
        let parsed = parse_v2_bindings(v2_action);
        if parsed.malformed {
            return true;
        }
        for lw in v2_json_array(v2_action, "linkWrites") {
            if v2_json_str(lw, "link") == Some(link)
                && v2_json_str(lw, "objectType") == Some(object_type)
                && v2_json_str(lw, "alias")
                    .and_then(|a| parsed.by_name.get(a))
                    .is_some_and(|b| b.mode != V2BindingMode::Produce)
            {
                return true;
            }
        }
    }
    false
}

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
) -> Result<ApprovalGraph, SodRejection> {
    let lc_prop = lc.property.as_str();
    let tr_ids: BTreeMap<&str, &str> = lc
        .transitions
        .iter()
        .map(|t| (t.id.as_str(), t.id.as_str()))
        .collect();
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
    let unapproved_reachable = bfs_paths(&lc.initial, &non_gate_out);
    let mut all_out = non_gate_out.clone();
    for &(from, to, tr_id) in &gate_edges {
        all_out.entry(from).or_default().push((to, tr_id));
    }
    let reachable_from_init = bfs_paths(&lc.initial, &all_out);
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
    let trs = action_transitions_on(
        set,
        action,
        app_ty_def.name.as_str(),
        app_lc.property.as_str(),
    );
    !trs.is_empty()
        && trs.iter().all(|tr_id| {
            app_lc
                .transitions
                .iter()
                .find(|t| t.id.as_str() == tr_id)
                .is_some_and(|t| {
                    !required_app_states.contains(&t.to)
                        && !app_lc
                            .transitions
                            .iter()
                            .any(|next| next.from.contains(&t.to))
                })
        })
}

pub(super) fn all_reopens_increment_cycle(
    set: &ExtractedSet,
    object_type: &str,
    lc: &Lifecycle,
    cycle_prop: &str,
) -> bool {
    let mut out: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for tr in &lc.transitions {
        for from in &tr.from {
            out.entry(from.as_str())
                .or_default()
                .push((tr.to.as_str(), tr.id.as_str()));
        }
    }
    for tr in &lc.transitions {
        if !transition_is_in_cycle(tr, &out) {
            continue;
        }
        let mut found_action = false;
        for act in &set.actions {
            let trs = action_transitions_on(set, act, object_type, lc.property.as_str());
            if !contains_string(&trs, tr.id.as_str()) {
                continue;
            }
            found_action = true;
            if !action_increments_cycle(act, object_type, cycle_prop) {
                return false;
            }
        }
        if !found_action {
            return false;
        }
    }
    true
}

fn transition_is_in_cycle(
    tr: &norn_ir::Transition,
    out: &BTreeMap<&str, Vec<(&str, &str)>>,
) -> bool {
    tr.from
        .iter()
        .any(|from| can_reach(tr.to.as_str(), from.as_str(), out))
}

fn contains_string(items: &[String], needle: &str) -> bool {
    items.iter().any(|id| id == needle)
}

fn action_increments_cycle(act: &ActionRoot, object_type: &str, cycle_prop: &str) -> bool {
    let Some(v2_action) = is_pure_v2_action(act) else {
        return false;
    };
    v2_json_array(v2_action, "writes").iter().any(|w| {
        v2_json_str(w, "objectType") == Some(object_type)
            && v2_json_str(w, "property") == Some(cycle_prop)
            && v2_json_str(w, "binding").is_some_and(|b| {
                v2_json_get(w, "rule")
                    .and_then(decode_v3_rule)
                    .is_some_and(|rule| is_strictly_incrementing_int_write(&rule, b, cycle_prop))
            })
    })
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

fn non_v2_action_may_mutate_prop(
    act: &ActionRoot,
    term: &str,
    is_related: &dyn Fn(&str) -> bool,
) -> bool {
    if act.synchronous_rule.is_some() && act.writes.iter().any(|w| is_related(&w.entity_kind)) {
        return true;
    }
    match &act.effect_program {
        Some(ActionEffectProgram::UpsertInputObject {
            write_mode: UpsertWriteMode::CreateOnly,
            ..
        }) => false,
        Some(ActionEffectProgram::UpsertInputObject { object_kind, .. }) => is_related(object_kind),
        Some(ActionEffectProgram::MutateParentWithRows { object_kind, .. }) => {
            is_related(object_kind) || act.writes.iter().any(|w| is_related(&w.entity_kind))
        }
        Some(ActionEffectProgram::FireTransition {
            object_kind,
            set_fields,
            accept_receipt,
            ..
        }) => {
            is_related(object_kind)
                && (set_fields.keys().any(|p| p.as_str() == term)
                    || accept_receipt.as_ref().is_some_and(|r| {
                        r.digest_property.as_str() == term
                            || r.result_bindings.keys().any(|p| p.as_str() == term)
                    }))
        }
        None => act
            .writes
            .iter()
            .any(|w| w.change != WriteChange::Created && is_related(&w.entity_kind)),
    }
}

fn violation(reason: String) -> SodRejection {
    SodRejection {
        classification: SodClassification::DemonstratedViolation,
        reason,
    }
}

fn unproven(reason: String) -> SodRejection {
    SodRejection {
        classification: SodClassification::UnprovenPath,
        reason,
    }
}
