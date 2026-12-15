//! Positive structural verification of restrictive emergency stops (`AC3`).
//!
//! An action declared as `SeparationOfDutiesDecl::EmergencyStop` is credited
//! ONLY when positive structural evidence proves:
//! 1. Zero external commands, timers, ledger transfers, quantity effects,
//!    link writes, owned-row mutations, receipt acceptances, compensations,
//!    synchronous writers, or newly produced objects.
//! 2. Writes ONLY the declared lifecycle property to a constant non-initial,
//!    non-`Completed`, non-`immutable` target state (plus optional exact
//!    host-stamped non-creator/non-grant audit timestamps or actor ids).
//! 3. Strictly authority-reducing relative to its source states (never widens
//!    `AccessRule` grants, never enables forward operational transitions, and
//!    never restores authority from a stopped state).
//!
//! Action names and terminal/outcome labels NEVER establish safety on their own.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{
    AccessCondition, AccessLiteral, ResourceCompareOp, ResourceOperand, SeparationOfDutiesDecl,
};
use norn_ir::{
    ActionEffectProgram, ActionRoot, Lifecycle, LifecycleOutcome, PropertyType, WriteChange,
};

use super::super::{
    ExtractedSet, SodClassification, action_v2_accepts_receipt, action_v2_commands, action_v2_decl,
    action_v2_ext, effective_object_key_props, effective_object_lifecycles,
    effective_object_properties, effective_protected_props, v2_action_transitions, v2_json_array,
    v2_json_get, v2_json_str, v2_written_enum_state,
};
use super::v2_creators::{
    V2CreatorAnalysis, is_exact_host_audit_stamp_rule, is_pure_v2_action, parse_v2_bindings,
};

pub(super) struct SodRejection {
    pub(super) classification: SodClassification,
    pub(super) reason: String,
}

pub(super) struct EmergencyStopAnalysis {
    /// Verified `(action_id, object_type, lifecycle, transition_id)` stops.
    pub(super) credited: BTreeSet<(String, String, String, String)>,
    /// Verified stop states `(object_type, lifecycle, state)` (terminal or pause).
    pub(super) verified_stop_states: BTreeSet<(String, String, String)>,
    /// V2 terminal states where every incoming transition is a verified stop.
    pub(super) verified_terminal_stops: BTreeSet<(String, String, String)>,
    /// Transitions `(object_type, lifecycle, transition_id)` that leave a
    /// verified stop state into a non-stop state (authority restoration).
    pub(super) authority_restorations: BTreeSet<(String, String, String)>,
    /// Exact classification and explanation for rejected `EmergencyStop` decls.
    pub(super) rejections: BTreeMap<(String, String), SodRejection>,
}

struct PureStopCandidate {
    action_id: String,
    object_type: String,
    lifecycle: String,
    transition_id: String,
    from_states: BTreeSet<String>,
    target_state: String,
}

pub(super) fn analyze_emergency_stops(
    set: &ExtractedSet,
    ambiguous: &BTreeSet<&str>,
    v2_creators: &V2CreatorAnalysis,
) -> EmergencyStopAnalysis {
    let actions_by_id = index_unique_actions(set, ambiguous);
    let mut rejections = BTreeMap::new();
    let mut terminal_candidates = Vec::new();
    let mut non_terminal_candidates = Vec::new();

    for policy in &set.policies {
        for decl in &policy.separation_of_duties {
            let SeparationOfDutiesDecl::EmergencyStop {
                action,
                resource_type,
                binding,
                lifecycle,
            } = decl
            else {
                continue;
            };
            let lc_prop = lifecycle
                .as_ref()
                .map_or("status", norn_ir::PropertyId::as_str);
            let key = (action.clone(), resource_type.as_str().to_owned());
            match verify_candidate(
                set,
                &actions_by_id,
                ambiguous,
                v2_creators,
                (action, resource_type.as_str(), binding.as_deref(), lc_prop),
            ) {
                Ok((candidate, is_terminal)) => {
                    if is_terminal {
                        terminal_candidates.push(candidate);
                    } else {
                        non_terminal_candidates.push(candidate);
                    }
                }
                Err(rejection) => {
                    rejections.entry(key).or_insert(rejection);
                }
            }
        }
    }

    finish_emergency_stops(
        set,
        terminal_candidates,
        non_terminal_candidates,
        rejections,
    )
}

fn finish_emergency_stops(
    set: &ExtractedSet,
    terminal_candidates: Vec<PureStopCandidate>,
    non_terminal_candidates: Vec<PureStopCandidate>,
    mut rejections: BTreeMap<(String, String), SodRejection>,
) -> EmergencyStopAnalysis {
    let mut credited = BTreeSet::new();
    let mut verified_stop_states = BTreeSet::new();
    let mut terminal_stop_states = BTreeSet::new();
    for cand in &terminal_candidates {
        credited.insert((
            cand.action_id.clone(),
            cand.object_type.clone(),
            cand.lifecycle.clone(),
            cand.transition_id.clone(),
        ));
        let st = (
            cand.object_type.clone(),
            cand.lifecycle.clone(),
            cand.target_state.clone(),
        );
        verified_stop_states.insert(st.clone());
        terminal_stop_states.insert(st);
    }

    let pure_stop_actions: BTreeSet<(String, String, String, String)> = terminal_candidates
        .iter()
        .chain(&non_terminal_candidates)
        .map(|c| {
            (
                c.action_id.clone(),
                c.object_type.clone(),
                c.lifecycle.clone(),
                c.transition_id.clone(),
            )
        })
        .collect();

    for cand in &non_terminal_candidates {
        if let Err(rejection) =
            verify_non_terminal_stop(set, cand, &pure_stop_actions, &terminal_stop_states)
        {
            rejections
                .entry((cand.action_id.clone(), cand.object_type.clone()))
                .or_insert(rejection);
            continue;
        }
        credited.insert((
            cand.action_id.clone(),
            cand.object_type.clone(),
            cand.lifecycle.clone(),
            cand.transition_id.clone(),
        ));
        verified_stop_states.insert((
            cand.object_type.clone(),
            cand.lifecycle.clone(),
            cand.target_state.clone(),
        ));
    }

    let verified_terminal_stops = compute_verified_terminal_stops(set, &credited);
    let authority_restorations = compute_authority_restorations(set, &verified_stop_states);

    EmergencyStopAnalysis {
        credited,
        verified_stop_states,
        verified_terminal_stops,
        authority_restorations,
        rejections,
    }
}

fn index_unique_actions<'a>(
    set: &'a ExtractedSet,
    ambiguous: &BTreeSet<&str>,
) -> BTreeMap<&'a str, &'a ActionRoot> {
    set.actions
        .iter()
        .filter(|a| !BTreeSet::contains(ambiguous, a.action_id.as_str()))
        .map(|a| (a.action_id.as_str(), a))
        .collect()
}

fn verify_candidate(
    set: &ExtractedSet,
    actions_by_id: &BTreeMap<&str, &ActionRoot>,
    ambiguous: &BTreeSet<&str>,
    v2_creators: &V2CreatorAnalysis,
    spec: (&str, &str, Option<&str>, &str),
) -> Result<(PureStopCandidate, bool), SodRejection> {
    let (action_id, object_type, binding, lc_prop) = spec;
    if ambiguous.contains(action_id) {
        return Err(unproven(format!(
            "emergencyStop action `{action_id}` has duplicate action definitions"
        )));
    }
    let Some(&action) = actions_by_id.get(action_id) else {
        return Err(unproven(format!(
            "emergencyStop action `{action_id}` is not declared in the artifact set"
        )));
    };
    let Some(ty) = set.object_types.get(object_type) else {
        return Err(unproven(format!(
            "emergencyStop resource `{object_type}` is not declared"
        )));
    };
    let Some(lc) = effective_object_lifecycles(set, ty)
        .into_iter()
        .find(|lc| lc.property.as_str() == lc_prop)
    else {
        return Err(unproven(format!(
            "emergencyStop resource `{object_type}` has no lifecycle `{lc_prop}`"
        )));
    };

    check_action_effect_purity(set, action, ty, lc, binding, v2_creators)?;
    let (tr_id, from_states, target_state) =
        extract_single_stop_transition(set, action, object_type, lc)?;
    check_target_state_restrictive(set, action_id, object_type, lc, &from_states, &target_state)?;

    let is_terminal = !lc
        .transitions
        .iter()
        .any(|tr| tr.from.iter().any(|s| s == &target_state));
    Ok((
        PureStopCandidate {
            action_id: action_id.to_owned(),
            object_type: object_type.to_owned(),
            lifecycle: lc_prop.to_owned(),
            transition_id: tr_id,
            from_states,
            target_state,
        },
        is_terminal,
    ))
}

fn check_action_effect_purity(
    set: &ExtractedSet,
    action: &ActionRoot,
    ty: &norn_ir::ObjectTypeDef,
    lc: &Lifecycle,
    explicit_binding: Option<&str>,
    v2_creators: &V2CreatorAnalysis,
) -> Result<(), SodRejection> {
    if !action.commands.is_empty() || !action_v2_commands(action).is_empty() {
        return Err(violation(format!(
            "emergencyStop `{}` emits outbound commands (external effects cannot hide behind a stop policy)",
            action.action_id
        )));
    }
    if action.quantity_effect.is_some()
        || action.compensation.is_some()
        || action.synchronous_rule.is_some()
        || !action.create_links.is_empty()
    {
        return Err(violation(format!(
            "emergencyStop `{}` carries non-restrictive quantity, link, compensation, or synchronous-rule effects",
            action.action_id
        )));
    }
    if let Some(program) = &action.effect_program {
        return match program {
            ActionEffectProgram::FireTransition {
                object_kind,
                lifecycle,
                set_fields,
                accept_receipt,
                ..
            } if object_kind == ty.name.as_str()
                && lifecycle.as_str() == lc.property.as_str()
                && set_fields.is_empty()
                && accept_receipt.is_none() =>
            {
                Ok(())
            }
            ActionEffectProgram::FireTransition { .. }
            | ActionEffectProgram::UpsertInputObject { .. }
            | ActionEffectProgram::MutateParentWithRows { .. } => Err(violation(format!(
                "emergencyStop `{}` performs non-restrictive v1 effects or field writes",
                action.action_id
            ))),
        };
    }
    check_v2_stop_purity(set, action, ty, lc, explicit_binding, v2_creators)
}

fn check_v2_stop_purity(
    set: &ExtractedSet,
    action: &ActionRoot,
    ty: &norn_ir::ObjectTypeDef,
    lc: &Lifecycle,
    explicit_binding: Option<&str>,
    v2_creators: &V2CreatorAnalysis,
) -> Result<(), SodRejection> {
    let (Some(v2_action), Some(ext)) = (is_pure_v2_action(action), action_v2_ext(action)) else {
        return Err(unproven(format!(
            "emergencyStop `{}` is not a pure inspectable v2 action",
            action.action_id
        )));
    };
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return Err(unproven(format!(
            "emergencyStop `{}` has malformed v2 contract bindings",
            action.action_id
        )));
    }
    if action_v2_accepts_receipt(action)
        || parsed
            .by_name
            .values()
            .any(|b| b.mode == super::v2_creators::V2BindingMode::Produce)
        || action
            .writes
            .iter()
            .any(|w| w.change != WriteChange::Modified || w.entity_kind != ty.name.as_str())
    {
        return Err(violation(format!(
            "emergencyStop `{}` creates objects, accepts receipts, or writes unrelated entity types",
            action.action_id
        )));
    }
    let forbidden_clauses = [
        "timers",
        "transfers",
        "quantityEffects",
        "linkWrites",
        "ownedRows",
        "stateTransitions",
    ];
    for container in [v2_action, ext] {
        for clause in forbidden_clauses {
            let present = match v2_json_get(container, clause) {
                None | Some(norn_ir::JsonValue::Null) => false,
                Some(norn_ir::JsonValue::Array(arr)) => !arr.is_empty(),
                Some(
                    norn_ir::JsonValue::Bool(_)
                    | norn_ir::JsonValue::Number(_)
                    | norn_ir::JsonValue::String(_)
                    | norn_ir::JsonValue::Object(_),
                ) => true,
            };
            if present {
                return Err(violation(format!(
                    "emergencyStop `{}` declares non-restrictive `{clause}` effects",
                    action.action_id
                )));
            }
        }
    }
    let target_binding = resolve_stop_binding(&parsed, ty.name.as_str(), explicit_binding)?;
    check_v2_stop_writes(
        set,
        StopWriteTarget {
            action,
            v2_action,
            parsed: &parsed,
            binding: target_binding,
            ty,
            lc,
        },
        v2_creators,
    )
}

struct StopWriteTarget<'a> {
    action: &'a ActionRoot,
    v2_action: &'a norn_ir::JsonValue,
    parsed: &'a super::v2_creators::ParsedBindings,
    binding: &'a str,
    ty: &'a norn_ir::ObjectTypeDef,
    lc: &'a Lifecycle,
}

fn resolve_stop_binding<'a>(
    parsed: &'a super::v2_creators::ParsedBindings,
    object_type: &str,
    explicit_binding: Option<&str>,
) -> Result<&'a str, SodRejection> {
    if let Some(name) = explicit_binding {
        let Some(binding) = parsed.by_name.get(name) else {
            return Err(unproven(format!(
                "emergencyStop binding `{name}` does not exist on action"
            )));
        };
        if binding.object_type != object_type {
            return Err(violation(format!(
                "emergencyStop binding `{name}` targets `{}`, not `{object_type}`",
                binding.object_type
            )));
        }
        return Ok(name);
    }
    let matches: Vec<&str> = parsed
        .by_name
        .iter()
        .filter(|(_, b)| b.object_type == object_type)
        .map(|(name, _)| name.as_str())
        .collect();
    match matches.as_slice() {
        [single] => Ok(single),
        [] => Err(unproven(format!(
            "emergencyStop action binds no row of `{object_type}`"
        ))),
        _ => Err(unproven(format!(
            "emergencyStop action binds multiple rows of `{object_type}`; specify `binding`"
        ))),
    }
}

fn check_v2_stop_writes(
    set: &ExtractedSet,
    target: StopWriteTarget<'_>,
    v2_creators: &V2CreatorAnalysis,
) -> Result<(), SodRejection> {
    let key_props = effective_object_key_props(set, target.ty);
    let lc_props: BTreeSet<&str> = effective_object_lifecycles(set, target.ty)
        .into_iter()
        .map(|l| l.property.as_str())
        .collect();
    let protected = effective_protected_props(set, target.ty);
    let creator_props = v2_creators
        .immutable_creator_props
        .get(target.ty.name.as_str());
    let policy_read_props = policy_resource_props(set, target.ty.name.as_str());
    let prop_types: BTreeMap<&str, &PropertyType> = effective_object_properties(set, target.ty)
        .into_iter()
        .map(|p| (p.id.as_str(), &p.property_type))
        .collect();

    let mut lc_writes = 0usize;
    for write in v2_json_array(target.v2_action, "writes") {
        let (Some(b), Some(obj), Some(prop), Some(rule)) = (
            v2_json_str(write, "binding"),
            v2_json_str(write, "objectType"),
            v2_json_str(write, "property"),
            v2_json_get(write, "rule"),
        ) else {
            return Err(unproven(format!(
                "emergencyStop `{}` contains an uninspectable write",
                target.action.action_id
            )));
        };
        if b != target.binding || obj != target.ty.name.as_str() {
            return Err(violation(format!(
                "emergencyStop `{}` writes outside its single target binding `{}`",
                target.action.action_id, target.binding
            )));
        }
        if prop == target.lc.property.as_str() {
            if v2_written_enum_state(rule).is_none() {
                return Err(unproven(format!(
                    "emergencyStop `{}` writes a non-constant lifecycle state",
                    target.action.action_id
                )));
            }
            lc_writes = lc_writes.saturating_add(1);
            continue;
        }
        let audit_type_ok = matches!(
            prop_types.get(prop),
            Some(PropertyType::Text { .. } | PropertyType::Timestamp { .. } | PropertyType::Date)
        );
        let audit_safe = audit_type_ok
            && !BTreeSet::contains(&key_props, prop)
            && !BTreeSet::contains(&lc_props, prop)
            && !BTreeSet::contains(&protected, prop)
            && creator_props.is_none_or(|props| !BTreeSet::contains(props, prop))
            && !BTreeSet::contains(&policy_read_props, prop)
            && is_exact_host_audit_stamp_rule(target.v2_action, target.parsed, rule);
        if !audit_safe {
            return Err(violation(format!(
                "emergencyStop `{}` mutates non-audit property `{prop}` on `{obj}`",
                target.action.action_id
            )));
        }
    }
    if lc_writes != 1 {
        return Err(unproven(format!(
            "emergencyStop `{}` must perform exactly one lifecycle transition write on `{}`",
            target.action.action_id,
            target.lc.property.as_str()
        )));
    }
    Ok(())
}

fn policy_resource_props<'a>(set: &'a ExtractedSet, object_type: &str) -> BTreeSet<&'a str> {
    let mut out = BTreeSet::new();
    for policy in &set.policies {
        for rule in &policy.rules {
            if rule.resource_type.as_str() != object_type {
                continue;
            }
            for cond in &rule.all_of {
                if let AccessCondition::Resource(res) = cond {
                    out.insert(res.name.as_str());
                }
            }
        }
    }
    out
}

fn extract_single_stop_transition(
    set: &ExtractedSet,
    action: &ActionRoot,
    object_type: &str,
    lc: &Lifecycle,
) -> Result<(String, BTreeSet<String>, String), SodRejection> {
    let tr_ids: Vec<String> = match &action.effect_program {
        Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            ..
        }) if object_kind == object_type && lifecycle.as_str() == lc.property.as_str() => {
            vec![transition.as_str().to_owned()]
        }
        Some(_) => Vec::new(),
        None => v2_action_transitions(set, action)
            .into_iter()
            .filter(|(ty, prop, _)| ty == object_type && prop == lc.property.as_str())
            .map(|(_, _, tr)| tr)
            .collect(),
    };
    let [tr_id] = tr_ids.as_slice() else {
        return Err(unproven(format!(
            "emergencyStop `{}` does not map to a single lifecycle transition on `{object_type}.{}`",
            action.action_id,
            lc.property.as_str()
        )));
    };
    let Some(tr) = lc.transitions.iter().find(|t| t.id.as_str() == tr_id) else {
        return Err(unproven(format!(
            "emergencyStop `{}` transition `{tr_id}` is missing from lifecycle `{}`",
            action.action_id,
            lc.property.as_str()
        )));
    };
    let from_states: BTreeSet<String> = tr.from.iter().cloned().collect();
    if from_states.is_empty() {
        return Err(unproven(format!(
            "emergencyStop `{}` transition `{tr_id}` has no declared source states",
            action.action_id
        )));
    }
    Ok((tr_id.clone(), from_states, tr.to.clone()))
}

fn check_target_state_restrictive(
    set: &ExtractedSet,
    action_id: &str,
    object_type: &str,
    lc: &Lifecycle,
    from_states: &BTreeSet<String>,
    target_state: &str,
) -> Result<(), SodRejection> {
    if lc.initial.iter().any(|s| s == target_state) {
        return Err(violation(format!(
            "emergencyStop `{action_id}` targets initial state `{target_state}` (restores authority rather than restricting it)"
        )));
    }
    if lc.immutable.iter().any(|s| s == target_state) {
        return Err(violation(format!(
            "emergencyStop `{action_id}` targets immutable state `{target_state}`"
        )));
    }
    if lc
        .endings
        .iter()
        .any(|e| e.state == target_state && matches!(e.outcome, LifecycleOutcome::Completed))
    {
        return Err(violation(format!(
            "emergencyStop `{action_id}` targets a `completed` ending `{target_state}` (completion cannot hide behind a stop declaration)"
        )));
    }
    for policy in &set.policies {
        for rule in &policy.rules {
            if rule.resource_type.as_str() != object_type {
                continue;
            }
            if rule_grants_stop_target(
                rule,
                action_id,
                lc.property.as_str(),
                from_states,
                target_state,
            ) {
                return Err(violation(format!(
                    "emergencyStop `{action_id}` target state `{target_state}` is explicitly granted operational actions by policy rule `{}`",
                    rule.rule_id
                )));
            }
        }
    }
    Ok(())
}

fn rule_grants_stop_target(
    rule: &norn_ir::access::AccessRule,
    action_id: &str,
    lc_prop: &str,
    from_states: &BTreeSet<String>,
    target_state: &str,
) -> bool {
    let grants_target_only = rule.all_of.iter().any(|cond| {
        matches!(
            cond,
            AccessCondition::Resource(res)
                if res.name == lc_prop
                    && matches!(res.op, ResourceCompareOp::Eq)
                    && matches!(&res.value, ResourceOperand::Literal(AccessLiteral::String(val)) if val == target_state)
        )
    });
    grants_target_only
        && !BTreeSet::contains(from_states, target_state)
        && rule.actions.iter().any(|a| a != action_id)
}

fn verify_non_terminal_stop(
    set: &ExtractedSet,
    cand: &PureStopCandidate,
    pure_stop_actions: &BTreeSet<(String, String, String, String)>,
    terminal_stop_states: &BTreeSet<(String, String, String)>,
) -> Result<(), SodRejection> {
    let Some(ty) = set.object_types.get(&cand.object_type) else {
        return Err(unproven("object type missing".to_owned()));
    };
    let Some(lc) = effective_object_lifecycles(set, ty)
        .into_iter()
        .find(|l| l.property.as_str() == cand.lifecycle)
    else {
        return Err(unproven("lifecycle missing".to_owned()));
    };
    let action_edges = collect_lifecycle_action_edges(set, &cand.object_type, &cand.lifecycle);
    for tr in &lc.transitions {
        if tr.to == cand.target_state {
            let actors = action_edges.get(tr.id.as_str());
            let all_stops = actors.is_some_and(|acts| {
                !acts.is_empty()
                    && acts.iter().all(|act| {
                        BTreeSet::contains(
                            pure_stop_actions,
                            &(
                                act.clone(),
                                cand.object_type.clone(),
                                cand.lifecycle.clone(),
                                tr.id.as_str().to_owned(),
                            ),
                        )
                    })
            });
            if !all_stops {
                return Err(violation(format!(
                    "emergencyStop `{}` target `{}` is also entered by non-stop transition `{}` (cannot prove state is strictly restrictive)",
                    cand.action_id,
                    cand.target_state,
                    tr.id.as_str()
                )));
            }
        }
        if transition_has_source(tr, &cand.target_state) {
            let to_terminal_stop = BTreeSet::contains(
                terminal_stop_states,
                &(
                    cand.object_type.clone(),
                    cand.lifecycle.clone(),
                    tr.to.clone(),
                ),
            );
            let returns_to_source = BTreeSet::contains(&cand.from_states, &tr.to);
            if !to_terminal_stop && !returns_to_source {
                return Err(violation(format!(
                    "emergencyStop `{}` target `{}` enables forward transition `{}` -> `{}` (not strictly authority-reducing)",
                    cand.action_id,
                    cand.target_state,
                    tr.id.as_str(),
                    tr.to
                )));
            }
        }
    }
    Ok(())
}

fn transition_has_source(tr: &norn_ir::Transition, state: &str) -> bool {
    tr.from.iter().any(|s| s == state)
}

fn collect_lifecycle_action_edges(
    set: &ExtractedSet,
    object_type: &str,
    lc_prop: &str,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for action in &set.actions {
        match &action.effect_program {
            Some(ActionEffectProgram::FireTransition {
                object_kind,
                lifecycle,
                transition,
                ..
            }) if object_kind == object_type && lifecycle.as_str() == lc_prop => {
                out.entry(transition.as_str().to_owned())
                    .or_default()
                    .insert(action.action_id.clone());
            }
            Some(_) => {}
            None => {
                for (ty, prop, tr) in v2_action_transitions(set, action) {
                    if ty == object_type && prop == lc_prop {
                        out.entry(tr).or_default().insert(action.action_id.clone());
                    }
                }
            }
        }
    }
    out
}

fn compute_verified_terminal_stops(
    set: &ExtractedSet,
    credited: &BTreeSet<(String, String, String, String)>,
) -> BTreeSet<(String, String, String)> {
    let mut out = BTreeSet::new();
    for (type_name, ty) in &set.object_types {
        if !set.entity_v2_extensions.contains_key(type_name) {
            continue;
        }
        for lc in effective_object_lifecycles(set, ty) {
            let lc_prop = lc.property.as_str();
            let edges = collect_lifecycle_action_edges(set, type_name, lc_prop);
            for term in &lc.terminal {
                if is_immutable_or_completed_terminal(lc, term) {
                    continue;
                }
                let incoming: Vec<&norn_ir::Transition> =
                    lc.transitions.iter().filter(|tr| &tr.to == term).collect();
                if incoming.is_empty() {
                    continue;
                }
                let all_verified = incoming.iter().all(|tr| {
                    edges.get(tr.id.as_str()).is_some_and(|acts| {
                        !acts.is_empty()
                            && acts.iter().all(|act| {
                                BTreeSet::contains(
                                    credited,
                                    &(
                                        act.clone(),
                                        type_name.clone(),
                                        lc_prop.to_owned(),
                                        tr.id.as_str().to_owned(),
                                    ),
                                )
                            })
                    })
                });
                if all_verified {
                    out.insert((type_name.clone(), lc_prop.to_owned(), term.clone()));
                }
            }
        }
    }
    out
}

fn is_immutable_or_completed_terminal(lc: &Lifecycle, term: &str) -> bool {
    lc.immutable.iter().any(|s| s == term)
        || lc
            .endings
            .iter()
            .any(|e| e.state == term && matches!(e.outcome, LifecycleOutcome::Completed))
}

fn compute_authority_restorations(
    set: &ExtractedSet,
    verified_stop_states: &BTreeSet<(String, String, String)>,
) -> BTreeSet<(String, String, String)> {
    let mut out = BTreeSet::new();
    for (type_name, ty) in &set.object_types {
        for lc in effective_object_lifecycles(set, ty) {
            let lc_prop = lc.property.as_str();
            for tr in &lc.transitions {
                let leaves_stop =
                    transition_leaves_stop(tr, type_name, lc_prop, verified_stop_states);
                let enters_non_stop = !BTreeSet::contains(
                    verified_stop_states,
                    &(type_name.clone(), lc_prop.to_owned(), tr.to.clone()),
                );
                if leaves_stop && enters_non_stop {
                    out.insert((
                        type_name.clone(),
                        lc_prop.to_owned(),
                        tr.id.as_str().to_owned(),
                    ));
                }
            }
        }
    }
    out
}

fn transition_leaves_stop(
    tr: &norn_ir::Transition,
    type_name: &str,
    lc_prop: &str,
    verified_stop_states: &BTreeSet<(String, String, String)>,
) -> bool {
    tr.from.iter().any(|from| {
        BTreeSet::contains(
            verified_stop_states,
            &(type_name.to_owned(), lc_prop.to_owned(), from.clone()),
        )
    })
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
