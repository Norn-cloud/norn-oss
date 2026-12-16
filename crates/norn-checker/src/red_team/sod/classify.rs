#![doc = " Diagnostic classification and shortest lifecycle witness extraction (`AC4`)."]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{ActionRoot, LifecycleOutcome};

use super::super::{
    ExtractedSet, SodClassification, as_str, effective_object_lifecycles, effective_protected_props,
};
use super::emergency_stop::EmergencyStopAnalysis;
use super::{SodCollection, v2_guard};

pub(super) fn sensitive_states(
    lc: &norn_ir::Lifecycle,
    v2: bool,
) -> impl Iterator<Item = (&str, &'static str)> {
    let completed = lc
        .endings
        .iter()
        .filter(|ending| matches!(ending.outcome, LifecycleOutcome::Completed))
        .map(|ending| (ending.state.as_str(), "completed"));
    let immutable = lc
        .immutable
        .iter()
        .map(|state| (state.as_str(), "immutable"));
    let terminal = lc
        .terminal
        .iter()
        .filter(move |_| v2)
        .map(|state| (state.as_str(), "v2 terminal"));
    immutable.chain(completed).chain(terminal)
}

pub(super) fn classify_finding(
    set: &ExtractedSet,
    collected: &SodCollection,
    action: Option<&ActionRoot>,
    target: (&str, &str, &str, &str),
    sensitivity: &'static str,
    has_unguarded_prefix: bool,
) -> (SodClassification, String) {
    let (action_id, object_type, lc_prop, tr_id) = target;
    let key = (action_id.to_owned(), object_type.to_owned());
    if let Some(rej) = collected.emergency_stops.rejections.get(&key) {
        return (rej.classification, rej.reason.clone());
    }
    if let Some(rej) = collected.prior_approvals.rejections.get(&key) {
        return (rej.classification, rej.reason.clone());
    }
    if collected.ambiguous.contains(action_id) {
        return (
            SodClassification::UnprovenPath,
            format!("Duplicate definitions of `{action_id}` prevent proving separation of duties."),
        );
    }
    if collected.emergency_stops.authority_restorations.contains(&(
        object_type.to_owned(),
        lc_prop.to_owned(),
        tr_id.to_owned(),
    )) {
        return (
            SodClassification::DemonstratedViolation,
            format!(
                "Transition `{tr_id}` restores authority from a stopped state without actor independence."
            ),
        );
    }
    if collected
        .v2_creators
        .observed_poisoned_types
        .contains(object_type)
    {
        return (
            SodClassification::UnprovenPath,
            format!(
                "Resource `{object_type}` is writable by observed/source mappings; creator-stamp immutability is unproven."
            ),
        );
    }
    if collected
        .policy_sod_subjects
        .get(action_id)
        .is_some_and(|others| others.iter().any(|o| o != object_type))
    {
        return (
            SodClassification::DemonstratedViolation,
            format!(
                "Maker-checker predicate on `{action_id}` is scoped to another resource type and does not establish independence from `{object_type}`'s creator."
            ),
        );
    }
    classify_guarded_or_fallback(
        set,
        collected,
        action,
        (action_id, object_type, tr_id),
        sensitivity,
        has_unguarded_prefix,
    )
}

fn classify_guarded_or_fallback(
    set: &ExtractedSet,
    collected: &SodCollection,
    action: Option<&ActionRoot>,
    (action_id, object_type, tr_id): (&str, &str, &str),
    sensitivity: &'static str,
    has_unguarded_prefix: bool,
) -> (SodClassification, String) {
    let key = (action_id.to_owned(), object_type.to_owned());
    let attempted_guard = BTreeSet::contains(&collected.independent_decls, &key)
        || action.is_some_and(|act| v2_guard::v2_attempted_actor_guard(act, object_type));
    if attempted_guard {
        let has_trusted_creator = set
            .object_types
            .get(object_type)
            .is_some_and(|ty| !effective_protected_props(set, ty).is_empty())
            || collected
                .v2_creators
                .immutable_creator_props
                .get(object_type)
                .is_some_and(|p| !p.is_empty());
        if !has_trusted_creator {
            return (
                SodClassification::DemonstratedViolation,
                format!(
                    "Actor independence guard on `{action_id}` relies on a caller-supplied, overwritable, or non-immutable creator stamp on `{object_type}`."
                ),
            );
        }
        return (
            SodClassification::UnprovenPath,
            format!(
                "Independence guard or declaration on `{action_id}` for `{object_type}` could not be proven unconditional on every bound transition."
            ),
        );
    }
    if !has_unguarded_prefix {
        return (
            SodClassification::UnspecifiedPolicy,
            format!(
                "No separation-of-duties or prior-approval policy declared for continuation `{action_id}` on `{object_type}`; declare `priorApproval` or `independentActor`."
            ),
        );
    }
    if sensitivity == "v2 terminal" {
        return (
            SodClassification::UnspecifiedPolicy,
            format!(
                "No separation-of-duties or emergency-stop policy declared for `{action_id}` reaching v2 terminal state on `{object_type}`; declare `independentActor` or `emergencyStop`."
            ),
        );
    }
    (
        SodClassification::DemonstratedViolation,
        format!(
            "Creator role can self-ratify `{object_type}.{tr_id}` via `{action_id}` from an initial state with no separation-of-duties control."
        ),
    )
}

pub(super) type State<'a> = (&'a str, &'a str, &'a str);
pub(super) type Paths<'a> = BTreeMap<State<'a>, (Option<&'a str>, &'static str)>;
pub(super) type Edges<'a> = BTreeMap<State<'a>, BTreeSet<&'a str>>;

pub(super) struct LifecyclePaths<'a> {
    pub(super) prefix: Paths<'a>,
    pub(super) suffix: Paths<'a>,
    pub(super) sources: Edges<'a>,
}

impl<'a> LifecyclePaths<'a> {
    pub(super) fn new(
        set: &'a ExtractedSet,
        eval: &'a norn_datalog::Evaluation,
        emergency_stops: &EmergencyStopAnalysis,
    ) -> Self {
        let mut prefix = Paths::new();
        let mut suffix = Paths::new();
        let mut sources = Edges::new();
        let mut outgoing = Edges::new();
        for (name, ty) in &set.object_types {
            let v2 = set.entity_v2_extensions.contains_key(name);
            let name = name.as_str();
            for lc in effective_object_lifecycles(set, ty) {
                let property = lc.property.as_str();
                for state in &lc.initial {
                    prefix.insert((name, property, state.as_str()), (None, "initial"));
                }
                for (state, reason) in sensitive_states(lc, v2) {
                    if reason == "v2 terminal"
                        && BTreeSet::contains(
                            &emergency_stops.verified_terminal_stops,
                            &(name.to_owned(), property.to_owned(), state.to_owned()),
                        )
                    {
                        continue;
                    }
                    suffix
                        .entry((name, property, state))
                        .or_insert((None, reason));
                }
                for tr in &lc.transitions {
                    sources
                        .entry((name, property, tr.id.as_str()))
                        .or_default()
                        .extend(tr.from.iter().map(String::as_str));
                    if BTreeSet::contains(
                        &emergency_stops.verified_stop_states,
                        &(name.to_owned(), property.to_owned(), tr.to.clone()),
                    ) {
                        for from in &tr.from {
                            outgoing
                                .entry((name, property, from.as_str()))
                                .or_default()
                                .insert(tr.to.as_str());
                        }
                    }
                }
            }
        }
        let mut incoming = Edges::new();
        for row in eval.tuples("edge_without_sod") {
            if let [t, l, from, to] = row.as_slice() {
                let (ty, lc) = (as_str(t), as_str(l));
                incoming
                    .entry((ty, lc, as_str(to)))
                    .or_default()
                    .insert(as_str(from));
                outgoing
                    .entry((ty, lc, as_str(from)))
                    .or_default()
                    .insert(as_str(to));
            }
        }
        Self {
            prefix: expand_paths(prefix, &outgoing),
            suffix: expand_paths(suffix, &incoming),
            sources,
        }
    }

    pub(super) fn approach(&self, ty: &'a str, lc: &'a str, tr: &'a str) -> Option<Vec<String>> {
        let from = self
            .sources
            .get(&(ty, lc, tr))?
            .iter()
            .copied()
            .find(|state| self.prefix.contains_key(&(ty, lc, *state)))?;
        let (mut states, _) = trace_path(&self.prefix, (ty, lc, from));
        states.reverse();
        Some(states)
    }
}

#[doc = " Multi-source breadth-first search over only the edges derived by the checker."]
#[doc = " Store one step toward the nearest seed per reachable state, even in cycles."]
pub(super) fn expand_paths<'a>(mut paths: Paths<'a>, edges: &Edges<'a>) -> Paths<'a> {
    let mut queue: VecDeque<_> = paths
        .iter()
        .map(|(&key, &(_, reason))| (key, reason))
        .collect();
    while let Some(((ty, lc, to), reason)) = queue.pop_front() {
        for &from in edges.get(&(ty, lc, to)).into_iter().flatten() {
            let key = (ty, lc, from);
            if let std::collections::btree_map::Entry::Vacant(slot) = paths.entry(key) {
                slot.insert((Some(to), reason));
                queue.push_back((key, reason));
            }
        }
    }
    paths
}

pub(super) fn trace_path<'a>(
    paths: &Paths<'a>,
    (ty, lc, start): State<'a>,
) -> (Vec<String>, &'static str) {
    let mut states = vec![start.to_owned()];
    let mut current = start;
    while let Some(&(next, reason)) = paths.get(&(ty, lc, current)) {
        let Some(next) = next else {
            return (states, reason);
        };
        states.push(next.to_owned());
        current = next;
    }
    (states, "unknown sensitivity")
}
