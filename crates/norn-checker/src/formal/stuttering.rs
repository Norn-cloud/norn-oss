//! Stuttering simulation verification for safe live lifecycle and flow upgrades.
//!
//! Decides whether a candidate definition `v2` stutter-simulates an installed
//! definition `v1` (Lamport / Browne-Clarke-Grümberg): every reachable
//! in-flight state of `v1` remains valid in `v2`, preserves terminal
//! reachability, and every observable transition `s1 --a--> s1'` in `v1` is
//! matched by a finite weak path `s2 --tau*--> u --a--> w --tau*--> s2'` in
//! `v2` with `(s1', s2')` remaining in the greatest stuttering simulation
//! relation.
//!
//! Turns live definition upgrades into an exact structural gate:
//! [`UpgradeVerdict::HotUpgradeable`] vs [`UpgradeVerdict::MigrationRequired`]
//! with concrete counterexample traces.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{Lifecycle, LifecycleOutcome};

/// One transition edge of an [`UpgradeLts`].
///
/// `label: None` denotes a silent (`tau`) internal refinement step; `Some(obs)`
/// denotes an observable transition or external effect.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UpgradeTransition {
    /// Source state.
    pub from: String,
    /// Observable label (`None` for silent internal refinement steps).
    pub label: Option<String>,
    /// Destination state.
    pub to: String,
}

/// Labeled transition system with silent (`tau`) steps used to verify live
/// upgrade safety via stuttering simulation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpgradeLts {
    /// All declared states.
    pub states: BTreeSet<String>,
    /// Initial states.
    pub initial: BTreeSet<String>,
    /// Terminal / accepting states.
    pub terminal: BTreeSet<String>,
    /// Optional observable outcome or classification tag per state.
    pub state_labels: BTreeMap<String, String>,
    /// Directed transitions (observable or silent).
    pub transitions: Vec<UpgradeTransition>,
}

impl UpgradeLts {
    /// Lowers a [`norn_ir::Lifecycle`] into an [`UpgradeLts`], treating any
    /// transition whose id appears in `silent_transitions` as a silent `tau`
    /// internal refinement step.
    #[must_use]
    pub fn from_lifecycle(lifecycle: &Lifecycle, silent_transitions: &BTreeSet<String>) -> Self {
        let mut states = BTreeSet::new();
        states.extend(lifecycle.initial.iter().cloned());
        states.extend(lifecycle.terminal.iter().cloned());
        for ending in &lifecycle.endings {
            states.insert(ending.state.clone());
        }
        for tr in &lifecycle.transitions {
            states.extend(tr.from.iter().cloned());
            states.insert(tr.to.clone());
        }

        let state_labels = lifecycle
            .endings
            .iter()
            .map(|ending| {
                (
                    ending.state.clone(),
                    outcome_label(ending.outcome).to_owned(),
                )
            })
            .collect();

        let mut transitions = Vec::new();
        for tr in &lifecycle.transitions {
            let label = if silent_transitions.contains(tr.id.as_str()) {
                None
            } else {
                Some(tr.id.0.clone())
            };
            for from in &tr.from {
                transitions.push(UpgradeTransition {
                    from: from.clone(),
                    label: label.clone(),
                    to: tr.to.clone(),
                });
            }
        }

        Self {
            states,
            initial: lifecycle.initial.iter().cloned().collect(),
            terminal: lifecycle.terminal.iter().cloned().collect(),
            state_labels,
            transitions,
        }
    }
}

const fn outcome_label(outcome: LifecycleOutcome) -> &'static str {
    match outcome {
        LifecycleOutcome::Completed => "completed",
        LifecycleOutcome::Compensated => "compensated",
        LifecycleOutcome::Cancelled => "cancelled",
        LifecycleOutcome::BreachedVisible => "breached_visible",
        LifecycleOutcome::Resting => "resting",
    }
}

/// One step in a counterexample execution trace from an initial state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceStep {
    /// Source state of the step.
    pub from: String,
    /// Transition label (`None` if silent).
    pub label: Option<String>,
    /// Target state of the step.
    pub to: String,
}

/// Why an in-flight state from `v1` would be stranded by installing `v2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrandedReason {
    /// State no longer exists in `v2`.
    RemovedState,
    /// State was terminal in `v1` but is no longer terminal in `v2`.
    TerminalStatusLost,
    /// Observable state classification/outcome changed between `v1` and `v2`.
    StateLabelChanged,
    /// State could reach a terminal state in `v1` but can no longer reach any
    /// terminal state in `v2`.
    TerminalReachabilityLost,
}

/// An in-flight state of `v1` stranded by `v2`, paired with a witness path
/// proving reachability from an initial state of `v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrandedState {
    /// Stranded state identifier.
    pub state: String,
    /// Exact structural reason the state is stranded.
    pub reason: StrandedReason,
    /// Shortest path from an initial state of `v1` reaching `state`.
    pub reach_trace: Vec<TraceStep>,
}

/// An observable (or silent) transition of `v1` that `v2` fails to
/// stutter-simulate from the matching in-flight state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenTransition {
    /// Source state in `v1`.
    pub from: String,
    /// Transition label in `v1` (`None` if silent).
    pub label: Option<String>,
    /// Target state in `v1`.
    pub to: String,
    /// Shortest path in `v1` from an initial state to `from`.
    pub reach_trace: Vec<TraceStep>,
}

/// Structural verdict for installing candidate definition `v2` over `v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpgradeVerdict {
    /// `v2` stutter-simulates every reachable in-flight state and observable
    /// transition of `v1` while preserving terminal reachability.
    HotUpgradeable {
        /// Greatest stuttering simulation relation restricted to reachable `v1`
        /// states: maps each `s1` to the set of `v2` states that simulate it.
        simulation_relation: BTreeMap<String, BTreeSet<String>>,
    },
    /// Installing `v2` without migrating in-flight instances can strand runs or
    /// break observable behavior.
    MigrationRequired {
        /// In-flight states removed or losing terminal compatibility/reachability.
        stranded_states: Vec<StrandedState>,
        /// Observable transitions lacking a matching stuttering path in `v2`.
        broken_transitions: Vec<BrokenTransition>,
    },
}

/// Checks whether candidate [`Lifecycle`] `v2` safely stutter-simulates
/// installed [`Lifecycle`] `v1`, where `silent_v2_transitions` identifies new
/// internal refinement steps in `v2`.
#[must_use]
pub fn check_lifecycle_upgrade(
    v1: &Lifecycle,
    v2: &Lifecycle,
    silent_v2_transitions: &BTreeSet<String>,
) -> UpgradeVerdict {
    let empty_silent = BTreeSet::new();
    let lts1 = UpgradeLts::from_lifecycle(v1, &empty_silent);
    let lts2 = UpgradeLts::from_lifecycle(v2, silent_v2_transitions);
    check_stuttering_simulation(&lts1, &lts2)
}

/// Computes the greatest stuttering simulation relation between `v1` and `v2`
/// and checks in-flight hot-upgrade safety.
#[must_use]
pub fn check_stuttering_simulation(v1: &UpgradeLts, v2: &UpgradeLts) -> UpgradeVerdict {
    let reach_traces = compute_reach_traces(v1);
    let reachable_v1: BTreeSet<String> = reach_traces.keys().cloned().collect();

    let can_term_v1 = states_reaching_terminal(v1);
    let can_term_v2 = states_reaching_terminal(v2);

    let tau_v2 = compute_tau_closure(v2);
    let weak_v2 = compute_weak_steps(v2, &tau_v2);
    let v1_outgoing = group_outgoing(v1);

    let tables = SimulationTables {
        v1,
        v2,
        reachable_v1: &reachable_v1,
        can_term_v1: &can_term_v1,
        can_term_v2: &can_term_v2,
        v1_outgoing: &v1_outgoing,
        tau_v2: &tau_v2,
        weak_v2: &weak_v2,
    };
    let relation = compute_greatest_simulation(&tables);

    let mut stranded_states = Vec::new();
    let mut broken_transitions = Vec::new();

    for state in &reachable_v1 {
        let trace = reach_traces.get(state).cloned().unwrap_or_default();
        if let Some(reason) = stranded_reason(v1, v2, state, &can_term_v1, &can_term_v2) {
            stranded_states.push(StrandedState {
                state: state.clone(),
                reason,
                reach_trace: trace.clone(),
            });
        }
        let anchored = relation
            .get(state)
            .is_some_and(|targets| targets.contains(state));
        if !anchored && v2.states.contains(state) {
            collect_broken_transitions(
                state,
                &trace,
                &v1_outgoing,
                &tau_v2,
                &weak_v2,
                &relation,
                &mut broken_transitions,
            );
        }
    }

    if stranded_states.is_empty() && broken_transitions.is_empty() {
        UpgradeVerdict::HotUpgradeable {
            simulation_relation: relation,
        }
    } else {
        UpgradeVerdict::MigrationRequired {
            stranded_states,
            broken_transitions,
        }
    }
}

fn stranded_reason(
    v1: &UpgradeLts,
    v2: &UpgradeLts,
    state: &str,
    can_term_v1: &BTreeSet<String>,
    can_term_v2: &BTreeSet<String>,
) -> Option<StrandedReason> {
    if !v2.states.contains(state) {
        return Some(StrandedReason::RemovedState);
    }
    if v1.terminal.contains(state) && !v2.terminal.contains(state) {
        return Some(StrandedReason::TerminalStatusLost);
    }
    if let Some(label_v1) = v1.state_labels.get(state)
        && v2.state_labels.get(state) != Some(label_v1)
    {
        return Some(StrandedReason::StateLabelChanged);
    }
    if can_term_v1.contains(state) && !can_term_v2.contains(state) {
        return Some(StrandedReason::TerminalReachabilityLost);
    }
    None
}

fn collect_broken_transitions(
    state: &str,
    trace: &[TraceStep],
    v1_outgoing: &BTreeMap<String, Vec<UpgradeTransition>>,
    tau_v2: &BTreeMap<String, BTreeSet<String>>,
    weak_v2: &BTreeMap<(String, String), BTreeSet<String>>,
    relation: &BTreeMap<String, BTreeSet<String>>,
    out: &mut Vec<BrokenTransition>,
) {
    let Some(edges) = v1_outgoing.get(state) else {
        return;
    };
    for edge in edges {
        let matched = transition_is_matched(state, edge, tau_v2, weak_v2, relation);
        if !matched {
            out.push(BrokenTransition {
                from: edge.from.clone(),
                label: edge.label.clone(),
                to: edge.to.clone(),
                reach_trace: trace.to_vec(),
            });
        }
    }
}

fn transition_is_matched(
    v2_state: &str,
    edge: &UpgradeTransition,
    tau_v2: &BTreeMap<String, BTreeSet<String>>,
    weak_v2: &BTreeMap<(String, String), BTreeSet<String>>,
    relation: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let Some(valid_targets) = relation.get(&edge.to) else {
        return false;
    };
    match &edge.label {
        None => tau_v2
            .get(v2_state)
            .is_some_and(|reached| reached.iter().any(|q| valid_targets.contains(q))),
        Some(obs) => weak_v2
            .get(&(v2_state.to_owned(), obs.clone()))
            .is_some_and(|reached| reached.iter().any(|q| valid_targets.contains(q))),
    }
}

struct SimulationTables<'a> {
    v1: &'a UpgradeLts,
    v2: &'a UpgradeLts,
    reachable_v1: &'a BTreeSet<String>,
    can_term_v1: &'a BTreeSet<String>,
    can_term_v2: &'a BTreeSet<String>,
    v1_outgoing: &'a BTreeMap<String, Vec<UpgradeTransition>>,
    tau_v2: &'a BTreeMap<String, BTreeSet<String>>,
    weak_v2: &'a BTreeMap<(String, String), BTreeSet<String>>,
}

fn compute_greatest_simulation(
    tables: &SimulationTables<'_>,
) -> BTreeMap<String, BTreeSet<String>> {
    // Seed R_0 with all locally compatible pairs (s1, s2).
    let mut relation: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for s1 in tables.reachable_v1 {
        let mut compatible = BTreeSet::new();
        for s2 in &tables.v2.states {
            if locally_compatible(
                tables.v1,
                tables.v2,
                s1,
                s2,
                tables.can_term_v1,
                tables.can_term_v2,
            ) {
                compatible.insert(s2.clone());
            }
        }
        relation.insert(s1.clone(), compatible);
    }

    // Greatest fixpoint refinement: remove any pair (s1, s2) that cannot match
    // every outgoing transition of s1.
    loop {
        let mut changed = false;
        let snapshot = relation.clone();
        for (s1, candidates) in &mut relation {
            let edges = tables.v1_outgoing.get(s1).map_or_default(Vec::as_slice);
            let before = candidates.len();
            candidates.retain(|s2| {
                edges.iter().all(|edge| {
                    transition_is_matched(s2, edge, tables.tau_v2, tables.weak_v2, &snapshot)
                })
            });
            if candidates.len() != before {
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    relation
}

fn locally_compatible(
    v1: &UpgradeLts,
    v2: &UpgradeLts,
    s1: &str,
    s2: &str,
    can_term_v1: &BTreeSet<String>,
    can_term_v2: &BTreeSet<String>,
) -> bool {
    if v1.terminal.contains(s1) && !v2.terminal.contains(s2) {
        return false;
    }
    if let Some(lbl) = v1.state_labels.get(s1)
        && v2.state_labels.get(s2) != Some(lbl)
    {
        return false;
    }
    !can_term_v1.contains(s1) || can_term_v2.contains(s2)
}

fn compute_reach_traces(lts: &UpgradeLts) -> BTreeMap<String, Vec<TraceStep>> {
    let outgoing = group_outgoing(lts);
    let mut traces: BTreeMap<String, Vec<TraceStep>> = BTreeMap::new();
    let mut queue = VecDeque::new();
    for init in &lts.initial {
        if lts.states.contains(init) && !traces.contains_key(init) {
            traces.insert(init.clone(), Vec::new());
            queue.push_back(init.clone());
        }
    }
    while let Some(state) = queue.pop_front() {
        let prefix = traces.get(&state).cloned().unwrap_or_default();
        if let Some(edges) = outgoing.get(&state) {
            for edge in edges {
                if lts.states.contains(&edge.to) && !traces.contains_key(&edge.to) {
                    let mut next_trace = prefix.clone();
                    next_trace.push(TraceStep {
                        from: edge.from.clone(),
                        label: edge.label.clone(),
                        to: edge.to.clone(),
                    });
                    traces.insert(edge.to.clone(), next_trace);
                    queue.push_back(edge.to.clone());
                }
            }
        }
    }
    traces
}

fn states_reaching_terminal(lts: &UpgradeLts) -> BTreeSet<String> {
    let mut reverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &lts.transitions {
        reverse
            .entry(edge.to.as_str())
            .or_default()
            .push(edge.from.as_str());
    }
    let mut can_reach = BTreeSet::new();
    let mut queue = VecDeque::new();
    for term in &lts.terminal {
        if lts.states.contains(term) && can_reach.insert(term.clone()) {
            queue.push_back(term.clone());
        }
    }
    while let Some(dst) = queue.pop_front() {
        if let Some(preds) = reverse.get(dst.as_str()) {
            for &src in preds {
                if lts.states.contains(src) && can_reach.insert(src.to_owned()) {
                    queue.push_back(src.to_owned());
                }
            }
        }
    }
    can_reach
}

fn group_outgoing(lts: &UpgradeLts) -> BTreeMap<String, Vec<UpgradeTransition>> {
    let mut map: BTreeMap<String, Vec<UpgradeTransition>> = BTreeMap::new();
    for edge in &lts.transitions {
        map.entry(edge.from.clone()).or_default().push(edge.clone());
    }
    for edges in map.values_mut() {
        edges.sort();
        edges.dedup();
    }
    map
}

/// Computes reflexive-transitive silent (`tau*`) reachability for every state.
fn compute_tau_closure(lts: &UpgradeLts) -> BTreeMap<String, BTreeSet<String>> {
    let mut silent_adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &lts.transitions {
        if edge.label.is_none() {
            silent_adj
                .entry(edge.from.as_str())
                .or_default()
                .push(edge.to.as_str());
        }
    }
    let mut closure = BTreeMap::new();
    for state in &lts.states {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        visited.insert(state.clone());
        queue.push_back(state.as_str());
        while let Some(cur) = queue.pop_front() {
            if let Some(nexts) = silent_adj.get(cur) {
                for &nxt in nexts {
                    if lts.states.contains(nxt) && visited.insert(nxt.to_owned()) {
                        queue.push_back(nxt);
                    }
                }
            }
        }
        closure.insert(state.clone(), visited);
    }
    closure
}

/// Computes weak observable reachability `q --tau*--> u --a--> w --tau*--> q'`
/// for every state `q` and observable label `a`.
fn compute_weak_steps(
    lts: &UpgradeLts,
    tau_closure: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<(String, String), BTreeSet<String>> {
    let mut obs_adj: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for edge in &lts.transitions {
        if let Some(label) = edge.label.as_deref() {
            obs_adj
                .entry(edge.from.as_str())
                .or_default()
                .push((label, edge.to.as_str()));
        }
    }

    let mut weak: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for (start, pre_tau) in tau_closure {
        for u in pre_tau {
            let Some(edges) = obs_adj.get(u.as_str()) else {
                continue;
            };
            for &(label, w) in edges {
                let entry = weak.entry((start.clone(), label.to_owned())).or_default();
                if let Some(post_tau) = tau_closure.get(w) {
                    entry.extend(post_tau.iter().cloned());
                } else {
                    entry.insert(w.to_owned());
                }
            }
        }
    }
    weak
}
