//! Stuttering simulation verification for safe live lifecycle and flow upgrades.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{Lifecycle, LifecycleOutcome};

use super::{bfs_reachable, has_in, lifecycle_states};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UpgradeTransition {
    pub from: String,
    pub label: Option<String>,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpgradeLts {
    pub states: BTreeSet<String>,
    pub initial: BTreeSet<String>,
    pub terminal: BTreeSet<String>,
    pub state_labels: BTreeMap<String, String>,
    pub transitions: Vec<UpgradeTransition>,
}

impl UpgradeLts {
    #[must_use]
    pub fn from_lifecycle(lifecycle: &Lifecycle, silent_transitions: &BTreeSet<String>) -> Self {
        let state_labels = lifecycle
            .endings
            .iter()
            .map(|e| (e.state.clone(), outcome_label(e.outcome).to_owned()))
            .collect();
        let mut transitions = Vec::new();
        for tr in &lifecycle.transitions {
            let label = (!has_in(silent_transitions, tr.id.as_str())).then(|| tr.id.0.clone());
            for from in &tr.from {
                transitions.push(UpgradeTransition {
                    from: from.clone(),
                    label: label.clone(),
                    to: tr.to.clone(),
                });
            }
        }
        Self {
            states: lifecycle_states(lifecycle, &[]),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceStep {
    pub from: String,
    pub label: Option<String>,
    pub to: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrandedReason {
    RemovedState,
    TerminalStatusLost,
    StateLabelChanged,
    TerminalReachabilityLost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrandedState {
    pub state: String,
    pub reason: StrandedReason,
    pub reach_trace: Vec<TraceStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenTransition {
    pub from: String,
    pub label: Option<String>,
    pub to: String,
    pub reach_trace: Vec<TraceStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpgradeVerdict {
    HotUpgradeable {
        simulation_relation: BTreeMap<String, BTreeSet<String>>,
    },
    MigrationRequired {
        stranded_states: Vec<StrandedState>,
        broken_transitions: Vec<BrokenTransition>,
    },
}

#[must_use]
pub fn check_lifecycle_upgrade(
    v1: &Lifecycle,
    v2: &Lifecycle,
    silent_v2_transitions: &BTreeSet<String>,
) -> UpgradeVerdict {
    check_stuttering_simulation(
        &UpgradeLts::from_lifecycle(v1, &BTreeSet::new()),
        &UpgradeLts::from_lifecycle(v2, silent_v2_transitions),
    )
}

#[must_use]
pub fn check_stuttering_simulation(v1: &UpgradeLts, v2: &UpgradeLts) -> UpgradeVerdict {
    let mut v1_out: BTreeMap<&str, BTreeSet<&UpgradeTransition>> = BTreeMap::new();
    for edge in &v1.transitions {
        v1_out.entry(edge.from.as_str()).or_default().insert(edge);
    }
    let reach_traces = compute_reach_traces(v1, &v1_out);
    let v1_states: Vec<&str> = reach_traces.keys().map(String::as_str).collect();
    let v1_idx: BTreeMap<_, _> = v1_states.iter().enumerate().map(|(i, &s)| (s, i)).collect();
    let v2_states: Vec<&str> = v2.states.iter().map(String::as_str).collect();
    let v2_idx: BTreeMap<_, _> = v2_states.iter().enumerate().map(|(i, &s)| (s, i)).collect();
    let (can_v1, can_v2) = (states_reaching_terminal(v1), states_reaching_terminal(v2));
    let tau_v2 = compute_tau_closure(v2, &v2_idx);
    let weak_v2 = compute_weak_steps(v2, &v2_idx, &tau_v2);
    let v1_edges: Vec<Vec<_>> = v1_states
        .iter()
        .map(|&s| {
            v1_out
                .get(s)
                .into_iter()
                .flatten()
                .map(|&e| (e, v1_idx.get(e.to.as_str()).copied()))
                .collect()
        })
        .collect();
    let rel = compute_greatest_simulation(
        v1,
        v2,
        (&v1_states, &v2_states),
        (&can_v1, &can_v2),
        (&v1_edges, &tau_v2, &weak_v2),
    );

    let (mut stranded_states, mut broken_transitions) = (Vec::new(), Vec::new());
    for (i, &state) in v1_states.iter().enumerate() {
        let trace = reach_traces.get(state).cloned().unwrap_or_default();
        if let Some(reason) = stranded_reason(v1, v2, state, &can_v1, &can_v2) {
            stranded_states.push(StrandedState {
                state: state.to_owned(),
                reason,
                reach_trace: trace.clone(),
            });
        }
        if let Some(&j) = v2_idx.get(state)
            && !rel.get(i).and_then(|r| r.get(j)).copied().unwrap_or(false)
            && let Some(edges) = v1_edges.get(i)
        {
            for &(e, target) in edges {
                if !edge_matched(j, e.label.as_deref(), target, &tau_v2, &weak_v2, &rel) {
                    broken_transitions.push(BrokenTransition {
                        from: e.from.clone(),
                        label: e.label.clone(),
                        to: e.to.clone(),
                        reach_trace: trace.clone(),
                    });
                }
            }
        }
    }
    if stranded_states.is_empty() && broken_transitions.is_empty() {
        let simulation_relation = v1_states
            .iter()
            .enumerate()
            .map(|(i, &s1)| {
                let targets = rel
                    .get(i)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(j, &ok)| {
                        ok.then(|| v2_states.get(j).map(|&s| s.to_owned()))
                            .flatten()
                    })
                    .collect();
                (s1.to_owned(), targets)
            })
            .collect();
        UpgradeVerdict::HotUpgradeable {
            simulation_relation,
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
    s: &str,
    can_v1: &BTreeSet<String>,
    can_v2: &BTreeSet<String>,
) -> Option<StrandedReason> {
    if !has_in(&v2.states, s) {
        Some(StrandedReason::RemovedState)
    } else if has_in(&v1.terminal, s) && !has_in(&v2.terminal, s) {
        Some(StrandedReason::TerminalStatusLost)
    } else if let Some(lbl) = v1.state_labels.get(s)
        && v2.state_labels.get(s) != Some(lbl)
    {
        Some(StrandedReason::StateLabelChanged)
    } else if has_in(can_v1, s) && !has_in(can_v2, s) {
        Some(StrandedReason::TerminalReachabilityLost)
    } else {
        None
    }
}

fn edge_matched(
    v2_state: usize,
    label: Option<&str>,
    target_v1: Option<usize>,
    tau_v2: &[Vec<usize>],
    weak_v2: &BTreeMap<(usize, &str), Vec<usize>>,
    rel: &[Vec<bool>],
) -> bool {
    let Some(row) = target_v1.and_then(|t| rel.get(t)) else {
        return false;
    };
    let reached: &[usize] = match label {
        None => tau_v2.get(v2_state).map_or(&[], Vec::as_slice),
        Some(obs) => weak_v2.get(&(v2_state, obs)).map_or(&[], Vec::as_slice),
    };
    reached
        .iter()
        .any(|&q| row.get(q).copied().unwrap_or(false))
}

type SimEdges<'a> = (
    &'a [Vec<(&'a UpgradeTransition, Option<usize>)>],
    &'a [Vec<usize>],
    &'a BTreeMap<(usize, &'a str), Vec<usize>>,
);

fn compute_greatest_simulation(
    v1: &UpgradeLts,
    v2: &UpgradeLts,
    (v1_s, v2_s): (&[&str], &[&str]),
    (can_v1, can_v2): (&BTreeSet<String>, &BTreeSet<String>),
    (v1_edges, tau_v2, weak_v2): SimEdges<'_>,
) -> Vec<Vec<bool>> {
    let mut rel: Vec<Vec<bool>> = v1_s
        .iter()
        .map(|&s1| {
            v2_s.iter()
                .map(|&s2| {
                    (!has_in(&v1.terminal, s1) || has_in(&v2.terminal, s2))
                        && v1
                            .state_labels
                            .get(s1)
                            .is_none_or(|lbl| v2.state_labels.get(s2) == Some(lbl))
                        && (!has_in(can_v1, s1) || has_in(can_v2, s2))
                })
                .collect()
        })
        .collect();
    loop {
        let (prev, mut changed) = (rel.clone(), false);
        for (row, edges) in rel.iter_mut().zip(v1_edges) {
            for (j, ok) in row.iter_mut().enumerate() {
                if *ok
                    && !edges.iter().all(|&(e, t)| {
                        edge_matched(j, e.label.as_deref(), t, tau_v2, weak_v2, &prev)
                    })
                {
                    *ok = false;
                    changed = true;
                }
            }
        }
        if !changed {
            return rel;
        }
    }
}

fn compute_reach_traces<'a>(
    lts: &'a UpgradeLts,
    outgoing: &BTreeMap<&'a str, BTreeSet<&'a UpgradeTransition>>,
) -> BTreeMap<String, Vec<TraceStep>> {
    let (mut traces, mut queue) = (BTreeMap::new(), VecDeque::new());
    for init in &lts.initial {
        if has_in(&lts.states, init) && !traces.contains_key(init) {
            traces.insert(init.clone(), Vec::new());
            queue.push_back(init.as_str());
        }
    }
    while let Some(state) = queue.pop_front() {
        let prefix = traces.get(state).cloned().unwrap_or_default();
        for &e in outgoing.get(state).into_iter().flatten() {
            if has_in(&lts.states, &e.to) && !traces.contains_key(&e.to) {
                let mut next = prefix.clone();
                next.push(TraceStep {
                    from: e.from.clone(),
                    label: e.label.clone(),
                    to: e.to.clone(),
                });
                traces.insert(e.to.clone(), next);
                queue.push_back(e.to.as_str());
            }
        }
    }
    traces
}

fn states_reaching_terminal(lts: &UpgradeLts) -> BTreeSet<String> {
    let mut rev: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &lts.transitions {
        rev.entry(edge.to.as_str())
            .or_default()
            .push(edge.from.as_str());
    }
    bfs_reachable(
        &lts.states,
        lts.terminal.iter().map(String::as_str),
        |dst| rev.get(dst).cloned().unwrap_or_default(),
    )
}

fn compute_tau_closure(lts: &UpgradeLts, idx: &BTreeMap<&str, usize>) -> Vec<Vec<usize>> {
    let n = idx.len();
    let mut adj = vec![Vec::new(); n];
    for e in &lts.transitions {
        if e.label.is_none()
            && let (Some(&u), Some(&v)) = (idx.get(e.from.as_str()), idx.get(e.to.as_str()))
            && let Some(list) = adj.get_mut(u)
        {
            list.push(v);
        }
    }
    (0..n)
        .map(|start| {
            let (mut seen, mut out, mut q) = (vec![false; n], vec![start], VecDeque::from([start]));
            if let Some(s) = seen.get_mut(start) {
                *s = true;
            }
            while let Some(cur) = q.pop_front() {
                for &nxt in adj.get(cur).into_iter().flatten() {
                    if let Some(s) = seen.get_mut(nxt)
                        && !*s
                    {
                        *s = true;
                        out.push(nxt);
                        q.push_back(nxt);
                    }
                }
            }
            out
        })
        .collect()
}

fn compute_weak_steps<'a>(
    lts: &'a UpgradeLts,
    idx: &BTreeMap<&str, usize>,
    tau: &[Vec<usize>],
) -> BTreeMap<(usize, &'a str), Vec<usize>> {
    let mut obs_adj = vec![Vec::new(); idx.len()];
    for e in &lts.transitions {
        if let Some(lbl) = e.label.as_deref()
            && let (Some(&u), Some(&v)) = (idx.get(e.from.as_str()), idx.get(e.to.as_str()))
            && let Some(list) = obs_adj.get_mut(u)
        {
            list.push((lbl, v));
        }
    }
    let mut weak: BTreeMap<(usize, &'a str), BTreeSet<usize>> = BTreeMap::new();
    for (start, pre) in tau.iter().enumerate() {
        for &u in pre {
            for &(lbl, w) in obs_adj.get(u).into_iter().flatten() {
                let entry = weak.entry((start, lbl)).or_default();
                if let Some(post) = tau.get(w) {
                    entry.extend(post.iter().copied());
                } else {
                    entry.insert(w);
                }
            }
        }
    }
    weak.into_iter()
        .map(|(k, s)| (k, s.into_iter().collect()))
        .collect()
}
