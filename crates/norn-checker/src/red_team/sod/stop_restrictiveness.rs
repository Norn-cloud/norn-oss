#![doc = " Authority-reduction and grant-monotonicity verification for `emergencyStop` (`AC3`)."]
#![doc = ""]
#![doc = " Ensures entering a stop target state never widens `AccessRule` grants (across"]
#![doc = " `Eq`, `Ne`, `In`, ordering, or `PrincipalAttribute` predicates) and never"]
#![doc = " unlocks non-transitioning v2 actions or forward lifecycle transitions."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{
    AccessCondition, AccessLiteral, AccessRule, ResourceCompareOp, ResourceCondition,
    ResourceOperand,
};
use norn_ir::{ActionEffectProgram, ActionRoot, Lifecycle, LifecycleOutcome, UpsertWriteMode};

use super::super::{ExtractedSet, SodClassification, action_v2_decl, effective_object_lifecycles};
use super::cycle_binding::v2_binding_transitions_on;
use super::emergency_stop::{PureStopCandidate, SodRejection, collect_lifecycle_action_edges};
use super::v2_creators::{V2BindingMode, is_pure_v2_action, parse_v2_bindings};
use super::v2_predicates::{StatusWidening, v2_binding_status_widening};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopKind {
    Terminal,
    NonTerminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateMatch {
    Admits,
    Denies,
    Unknown,
}

impl StateMatch {
    const fn and(self, next: Self) -> Self {
        match (self, next) {
            (Self::Denies, Self::Admits | Self::Denies | Self::Unknown)
            | (Self::Admits | Self::Unknown, Self::Denies) => Self::Denies,
            (Self::Unknown, Self::Admits | Self::Unknown) | (Self::Admits, Self::Unknown) => {
                Self::Unknown
            }
            (Self::Admits, Self::Admits) => Self::Admits,
        }
    }
}

pub(super) fn check_target_state_restrictive(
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
            check_rule_grant_monotonicity(
                rule,
                action_id,
                lc.property.as_str(),
                from_states,
                target_state,
            )?;
        }
    }
    Ok(())
}

fn check_rule_grant_monotonicity(
    rule: &AccessRule,
    action_id: &str,
    lc_prop: &str,
    from_states: &BTreeSet<String>,
    target_state: &str,
) -> Result<(), SodRejection> {
    if !rule.actions.iter().any(|a| a != action_id) {
        return Ok(());
    }
    let has_lc_cond = rule
        .all_of
        .iter()
        .any(|cond| matches!(cond, AccessCondition::Resource(res) if res.name == lc_prop));
    if !has_lc_cond {
        return Ok(());
    }
    let target_match = eval_rule_lc_state(rule, lc_prop, target_state);
    if target_match == StateMatch::Denies {
        return Ok(());
    }
    let mut any_from_denied = false;
    let mut all_from_admitted = true;
    for from in from_states {
        match eval_rule_lc_state(rule, lc_prop, from) {
            StateMatch::Admits => {}
            StateMatch::Denies => {
                any_from_denied = true;
                all_from_admitted = false;
            }
            StateMatch::Unknown => {
                all_from_admitted = false;
            }
        }
    }
    if target_match == StateMatch::Admits && all_from_admitted {
        return Ok(());
    }
    if any_from_denied {
        return Err(violation(format!(
            "emergencyStop `{action_id}` target state `{target_state}` is explicitly granted operational actions by policy rule `{}`",
            rule.rule_id
        )));
    }
    Err(unproven(format!(
        "emergencyStop `{action_id}` cannot prove policy rule `{}` does not widen operational grants in state `{target_state}`",
        rule.rule_id
    )))
}

fn eval_rule_lc_state(rule: &AccessRule, lc_prop: &str, state: &str) -> StateMatch {
    let mut acc = StateMatch::Admits;
    for cond in &rule.all_of {
        if let AccessCondition::Resource(res) = cond
            && res.name == lc_prop
        {
            acc = acc.and(eval_resource_cond(res, state));
        }
    }
    acc
}

fn eval_resource_cond(res: &ResourceCondition, state: &str) -> StateMatch {
    match res.op {
        ResourceCompareOp::Eq => match &res.value {
            ResourceOperand::Literal(AccessLiteral::String(val)) => {
                if val == state {
                    StateMatch::Admits
                } else {
                    StateMatch::Denies
                }
            }
            ResourceOperand::Literal(AccessLiteral::Bool(_) | AccessLiteral::Long(_)) => {
                StateMatch::Denies
            }
            ResourceOperand::PrincipalAttribute(_) => StateMatch::Unknown,
        },
        ResourceCompareOp::Ne => match &res.value {
            ResourceOperand::Literal(AccessLiteral::String(val)) => {
                if val == state {
                    StateMatch::Denies
                } else {
                    StateMatch::Admits
                }
            }
            ResourceOperand::Literal(AccessLiteral::Bool(_) | AccessLiteral::Long(_)) => {
                StateMatch::Admits
            }
            ResourceOperand::PrincipalAttribute(_) => StateMatch::Unknown,
        },
        ResourceCompareOp::In
        | ResourceCompareOp::Lt
        | ResourceCompareOp::Le
        | ResourceCompareOp::Gt
        | ResourceCompareOp::Ge => StateMatch::Unknown,
    }
}

pub(super) fn verify_non_terminal_stop(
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

#[doc = " Checks every non-stop action touching `cand.object_type` (including"]
#[doc = " non-transitioning actions that pin/write it) and rejects `cand` if entering"]
#[doc = " `cand.target_state` unlocks an action that was excluded in any `from_state`"]
#[doc = " or whose guard on `cand.lifecycle` cannot be proven non-widening."]
pub(super) fn verify_non_stop_actions_monotonic(
    set: &ExtractedSet,
    ambiguous: &BTreeSet<&str>,
    related: &BTreeMap<String, BTreeSet<String>>,
    cand: &PureStopCandidate,
    pure_stop_actions: &BTreeSet<(String, String, String, String)>,
    terminal_stop_states: &BTreeSet<(String, String, String)>,
    kind: StopKind,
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
    let allowed_restore_trs = allowed_stop_exit_transitions(lc, cand, terminal_stop_states, kind);
    let stop_action_ids: BTreeSet<&str> = pure_stop_actions
        .iter()
        .filter(|(_, ty_name, lc_prop, _)| {
            ty_name == &cand.object_type && lc_prop == &cand.lifecycle
        })
        .map(|(act_id, _, _, _)| act_id.as_str())
        .collect();
    let rel = related.get(&cand.object_type);
    let is_related = |name: &str| {
        name == cand.object_type || rel.is_some_and(|set| BTreeSet::contains(set, name))
    };

    for act in &set.actions {
        if act.action_id == cand.action_id
            || BTreeSet::contains(&stop_action_ids, act.action_id.as_str())
        {
            continue;
        }
        if BTreeSet::contains(ambiguous, act.action_id.as_str()) {
            if action_touches_related(act, &is_related) {
                return Err(unproven(format!(
                    "emergencyStop `{}` cannot verify non-widening across duplicate action `{}`",
                    cand.action_id, act.action_id
                )));
            }
            continue;
        }
        if let Some(v2_action) = is_pure_v2_action(act) {
            check_v2_non_stop_action(set, act, v2_action, cand, &is_related, &allowed_restore_trs)?;
        } else if action_v2_decl(act).is_some() && action_touches_related(act, &is_related) {
            return Err(unproven(format!(
                "emergencyStop `{}` cannot verify non-widening across hybrid action `{}`",
                cand.action_id, act.action_id
            )));
        } else if let Some(ActionEffectProgram::UpsertInputObject {
            object_kind,
            write_mode: UpsertWriteMode::DraftOnly { lifecycle, state },
            ..
        }) = &act.effect_program
            && is_related(object_kind)
            && lifecycle.as_str() == cand.lifecycle
            && state == &cand.target_state
            && !BTreeSet::contains(&cand.from_states, state.as_str())
        {
            return Err(violation(format!(
                "emergencyStop `{}` target state `{}` unlocks draft action `{}`",
                cand.action_id, cand.target_state, act.action_id
            )));
        }
    }
    Ok(())
}

fn check_v2_non_stop_action(
    set: &ExtractedSet,
    act: &ActionRoot,
    v2_action: &norn_ir::JsonValue,
    cand: &PureStopCandidate,
    is_related: &dyn Fn(&str) -> bool,
    allowed_restore_trs: &BTreeSet<&str>,
) -> Result<(), SodRejection> {
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        if parsed.mentioned_types.iter().any(|t| is_related(t))
            || act.writes.iter().any(|w| is_related(&w.entity_kind))
        {
            return Err(unproven(format!(
                "emergencyStop `{}` cannot prove malformed action `{}` does not widen in state `{}`",
                cand.action_id, act.action_id, cand.target_state
            )));
        }
        return Ok(());
    }
    let touched_bindings: Vec<(&str, &str)> = parsed
        .by_name
        .iter()
        .filter(|(_, b)| b.mode != V2BindingMode::Produce && is_related(&b.object_type))
        .map(|(name, b)| (name.as_str(), b.object_type.as_str()))
        .collect();
    if touched_bindings.is_empty() {
        return Ok(());
    }
    let by_binding = v2_binding_transitions_on(
        set,
        act,
        v2_action,
        &parsed,
        &cand.object_type,
        &cand.lifecycle,
    );
    for (b_name, b_type) in touched_bindings {
        if b_type == cand.object_type
            && let Some(ref map) = by_binding
            && let Some(trs) = map.get(b_name)
            && !trs.is_empty()
            && trs
                .iter()
                .all(|tr_id| BTreeSet::contains(allowed_restore_trs, tr_id.as_str()))
        {
            continue;
        }
        match v2_binding_status_widening(
            v2_action,
            &parsed,
            b_name,
            &cand.lifecycle,
            &cand.from_states,
            &cand.target_state,
        ) {
            StatusWidening::NoWidening => {}
            StatusWidening::DemonstratedWidening => {
                return Err(violation(format!(
                    "emergencyStop `{}` target state `{}` unlocks non-stop action `{}` on `{}`",
                    cand.action_id, cand.target_state, act.action_id, cand.object_type
                )));
            }
            StatusWidening::Unproven => {
                return Err(unproven(format!(
                    "emergencyStop `{}` cannot prove non-stop action `{}` does not widen in state `{}`",
                    cand.action_id, act.action_id, cand.target_state
                )));
            }
        }
    }
    Ok(())
}

fn allowed_stop_exit_transitions<'a>(
    lc: &'a Lifecycle,
    cand: &PureStopCandidate,
    terminal_stop_states: &BTreeSet<(String, String, String)>,
    kind: StopKind,
) -> BTreeSet<&'a str> {
    if kind == StopKind::Terminal {
        return BTreeSet::new();
    }
    let mut out = BTreeSet::new();
    for tr in &lc.transitions {
        if !transition_has_source(tr, &cand.target_state) {
            continue;
        }
        let to_terminal_stop = BTreeSet::contains(
            terminal_stop_states,
            &(
                cand.object_type.clone(),
                cand.lifecycle.clone(),
                tr.to.clone(),
            ),
        );
        let returns_to_source = BTreeSet::contains(&cand.from_states, &tr.to);
        if to_terminal_stop || returns_to_source {
            out.insert(tr.id.as_str());
        }
    }
    out
}

fn action_touches_related(act: &ActionRoot, is_related: &dyn Fn(&str) -> bool) -> bool {
    if act.writes.iter().any(|w| is_related(&w.entity_kind)) {
        return true;
    }
    if act
        .effect_program
        .as_ref()
        .is_some_and(|prog| is_related(prog.target().object_kind))
    {
        return true;
    }
    if let Some(v2_action) = action_v2_decl(act) {
        let parsed = parse_v2_bindings(v2_action);
        if parsed.malformed || parsed.mentioned_types.iter().any(|t| is_related(t)) {
            return true;
        }
    }
    false
}

fn transition_has_source(tr: &norn_ir::Transition, state: &str) -> bool {
    tr.from.iter().any(|s| s == state)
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
