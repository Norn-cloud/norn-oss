//! Myhill-Nerode / Hopcroft state minimization for deterministic lifecycles
//! and lowered flow state machines.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{Lifecycle, LifecycleOutcome, TransitionMode, TransitionTrigger};

use super::{bfs_reachable, has_in, lifecycle_states};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum StateLiveness {
    #[default]
    Active,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum StateMutability {
    #[default]
    Mutable,
    Immutable,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StateObservation {
    pub liveness: StateLiveness,
    pub outcome: Option<LifecycleOutcome>,
    pub mutability: StateMutability,
    pub ignored_events: BTreeSet<String>,
    pub tag: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TransitionModeKey {
    Request,
    Fact,
}

impl From<TransitionMode> for TransitionModeKey {
    fn from(mode: TransitionMode) -> Self {
        match mode {
            TransitionMode::Request => Self::Request,
            TransitionMode::Fact => Self::Fact,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransitionSignature {
    pub label: String,
    pub guards: Vec<String>,
    pub trigger: Option<TransitionTriggerKey>,
    pub mode: Option<TransitionModeKey>,
    pub compensated_by: Option<String>,
}

impl TransitionSignature {
    #[must_use]
    pub fn simple(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            guards: Vec::new(),
            trigger: None,
            mode: None,
            compensated_by: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TransitionTriggerKey {
    Timer { millis: String },
    Event { event: String },
}

impl From<&TransitionTrigger> for TransitionTriggerKey {
    fn from(trigger: &TransitionTrigger) -> Self {
        match trigger {
            TransitionTrigger::Timer { millis } => Self::Timer {
                millis: millis.clone(),
            },
            TransitionTrigger::Event { event } => Self::Event {
                event: event.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeterministicLts {
    pub states: BTreeSet<String>,
    pub initial: BTreeSet<String>,
    pub observations: BTreeMap<String, StateObservation>,
    pub transitions: BTreeMap<String, BTreeMap<TransitionSignature, String>>,
}

impl DeterministicLts {
    /// Lowers a declared [`norn_ir::Lifecycle`] into a [`DeterministicLts`].
    #[must_use]
    pub fn from_lifecycle(lifecycle: &Lifecycle, declared_states: &[String]) -> Self {
        let states = lifecycle_states(lifecycle, &[declared_states, &lifecycle.immutable]);
        let term_s: BTreeSet<&str> = lifecycle.terminal.iter().map(String::as_str).collect();
        let imm_s: BTreeSet<&str> = lifecycle.immutable.iter().map(String::as_str).collect();
        let outcomes: BTreeMap<&str, LifecycleOutcome> = lifecycle
            .endings
            .iter()
            .map(|e| (e.state.as_str(), e.outcome))
            .collect();
        let mut ignored: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for ev in &lifecycle.events {
            for st in ev.ignored_in.iter().flat_map(|ig| &ig.states) {
                ignored
                    .entry(st.as_str())
                    .or_default()
                    .insert(ev.id.clone());
            }
        }
        let observations = states
            .iter()
            .map(|st| {
                let s = st.as_str();
                (
                    st.clone(),
                    StateObservation {
                        liveness: if has_in(&term_s, s) {
                            StateLiveness::Terminal
                        } else {
                            StateLiveness::Active
                        },
                        outcome: outcomes.get(s).copied(),
                        mutability: if has_in(&imm_s, s) {
                            StateMutability::Immutable
                        } else {
                            StateMutability::Mutable
                        },
                        ignored_events: ignored.get(s).cloned().unwrap_or_default(),
                        tag: None,
                    },
                )
            })
            .collect();
        let mut transitions: BTreeMap<String, BTreeMap<TransitionSignature, String>> =
            BTreeMap::new();
        for tr in &lifecycle.transitions {
            let sig = TransitionSignature {
                label: tr.id.0.clone(),
                guards: tr
                    .guards
                    .iter()
                    .map(|g| {
                        crate::lifecycle_guard::fingerprint(g).unwrap_or_else(|_| {
                            norn_canonical::canonical_json_of(g).map_or_else(
                                |_| "invalid-core-guard".to_owned(),
                                |b| norn_canonical::hex::encode(&b),
                            )
                        })
                    })
                    .collect(),
                trigger: tr.trigger.as_ref().map(TransitionTriggerKey::from),
                mode: tr.mode.map(TransitionModeKey::from),
                compensated_by: tr.compensated_by.as_ref().map(|id| id.0.clone()),
            };
            for from in &tr.from {
                transitions
                    .entry(from.clone())
                    .or_default()
                    .insert(sig.clone(), tr.to.clone());
            }
        }
        Self {
            states,
            initial: lifecycle.initial.iter().cloned().collect(),
            observations,
            transitions,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedundantStateGroup {
    pub representative: String,
    pub states: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuotientTransition {
    pub from: String,
    pub signature: TransitionSignature,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimalMachine {
    pub states: Vec<String>,
    pub initial: Vec<String>,
    pub terminal: Vec<String>,
    pub observations: BTreeMap<String, StateObservation>,
    pub transitions: Vec<QuotientTransition>,
    pub state_to_representative: BTreeMap<String, String>,
}

impl MinimalMachine {
    /// Produces a state-name-independent canonical form (`s0`, `s1`, ...) via BFS.
    #[must_use]
    pub fn canonical_isomorphism_form(&self) -> Self {
        let mut adj: BTreeMap<&str, BTreeSet<(&TransitionSignature, &str)>> = BTreeMap::new();
        for tr in &self.transitions {
            adj.entry(tr.from.as_str())
                .or_default()
                .insert((&tr.signature, tr.to.as_str()));
        }
        let (mut rename, mut queue): (BTreeMap<&str, String>, VecDeque<&str>) =
            (BTreeMap::new(), VecDeque::new());
        for init in &self.initial {
            if !rename.contains_key(init.as_str()) {
                rename.insert(init.as_str(), format!("s{}", rename.len()));
                queue.push_back(init.as_str());
            }
        }
        while let Some(cur) = queue.pop_front() {
            for &(_, dst) in adj.get(cur).into_iter().flatten() {
                if !rename.contains_key(dst) {
                    rename.insert(dst, format!("s{}", rename.len()));
                    queue.push_back(dst);
                }
            }
        }
        for state in &self.states {
            if !rename.contains_key(state.as_str()) {
                rename.insert(state.as_str(), format!("s{}", rename.len()));
            }
        }
        let map = |n: &String| rename.get(n.as_str()).cloned().unwrap_or_else(|| n.clone());
        let sorted = |list: &[String]| {
            let mut out: Vec<_> = list.iter().map(map).collect();
            out.sort();
            out
        };
        let mut transitions: Vec<_> = self
            .transitions
            .iter()
            .map(|tr| QuotientTransition {
                from: map(&tr.from),
                signature: tr.signature.clone(),
                to: map(&tr.to),
            })
            .collect();
        transitions.sort();
        transitions.dedup();
        Self {
            states: sorted(&self.states),
            initial: sorted(&self.initial),
            terminal: sorted(&self.terminal),
            observations: self
                .observations
                .iter()
                .map(|(k, v)| (map(k), v.clone()))
                .collect(),
            transitions,
            state_to_representative: self
                .state_to_representative
                .iter()
                .map(|(o, r)| (o.clone(), map(r)))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimizationReport {
    pub redundant_groups: Vec<RedundantStateGroup>,
    pub unreachable_states: Vec<String>,
    pub quotient: MinimalMachine,
}

impl MinimizationReport {
    #[must_use]
    pub fn is_minimal(&self) -> bool {
        self.redundant_groups.is_empty() && self.unreachable_states.is_empty()
    }
}

#[must_use]
pub fn minimize_lifecycle(lifecycle: &Lifecycle, declared_states: &[String]) -> MinimizationReport {
    minimize_lts(&DeterministicLts::from_lifecycle(
        lifecycle,
        declared_states,
    ))
}

#[must_use]
pub fn minimize_lts(lts: &DeterministicLts) -> MinimizationReport {
    let reachable = bfs_reachable(
        &lts.states,
        lts.initial.iter().map(String::as_str),
        |state| {
            lts.transitions
                .get(state)
                .map_or_default(|e| e.values().map(String::as_str).collect())
        },
    );
    let unreachable_states: Vec<_> = lts
        .states
        .iter()
        .filter(|s| !has_in(&reachable, *s))
        .cloned()
        .collect();
    let reachable_vec: Vec<_> = reachable.into_iter().collect();
    if reachable_vec.is_empty() {
        return MinimizationReport {
            redundant_groups: Vec::new(),
            unreachable_states,
            quotient: MinimalMachine {
                states: Vec::new(),
                initial: Vec::new(),
                terminal: Vec::new(),
                observations: BTreeMap::new(),
                transitions: Vec::new(),
                state_to_representative: BTreeMap::new(),
            },
        };
    }
    let state_index: BTreeMap<_, _> = reachable_vec
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();
    let reverse_edges = build_reverse_transitions(lts, &reachable_vec, &state_index);
    let blocks = hopcroft_refine(lts, &reachable_vec, &reverse_edges);
    build_report(lts, &reachable_vec, unreachable_states, &blocks)
}

type ReverseEdges = Vec<BTreeMap<usize, Vec<usize>>>;

fn build_reverse_transitions(
    lts: &DeterministicLts,
    reachable: &[String],
    state_index: &BTreeMap<&str, usize>,
) -> ReverseEdges {
    let (mut sig_to_id, mut rev): (BTreeMap<&TransitionSignature, usize>, ReverseEdges) =
        (BTreeMap::new(), Vec::new());
    for (src_idx, state) in reachable.iter().enumerate() {
        for (sig, dst) in lts.transitions.get(state).into_iter().flatten() {
            let next_id = sig_to_id.len();
            let sym_id = *sig_to_id.entry(sig).or_insert_with(|| {
                rev.push(BTreeMap::new());
                next_id
            });
            if let (Some(&dst_idx), Some(map)) =
                (state_index.get(dst.as_str()), rev.get_mut(sym_id))
            {
                map.entry(dst_idx).or_default().push(src_idx);
            }
        }
    }
    rev
}

fn split_block(
    target_blk: usize,
    hitting: &BTreeSet<usize>,
    blocks: &mut Vec<BTreeSet<usize>>,
    state_to_block: &mut [usize],
    worklist: &mut BTreeSet<usize>,
) {
    let Some(existing_len) = blocks.get(target_blk).map(BTreeSet::len) else {
        return;
    };
    if hitting.is_empty() || hitting.len() == existing_len {
        return;
    }
    let new_blk_id = blocks.len();
    let mut new_members = BTreeSet::new();
    if let Some(target_set) = blocks.get_mut(target_blk) {
        for &s in hitting {
            target_set.remove(&s);
            new_members.insert(s);
        }
    }
    for &s in &new_members {
        if let Some(slot) = state_to_block.get_mut(s) {
            *slot = new_blk_id;
        }
    }
    let rem = blocks.get(target_blk).map_or(0, BTreeSet::len);
    let new_len = new_members.len();
    blocks.push(new_members);
    worklist.insert(if has_in(worklist, &target_blk) || new_len <= rem {
        new_blk_id
    } else {
        target_blk
    });
}

fn hopcroft_refine(
    lts: &DeterministicLts,
    reachable: &[String],
    reverse_edges: &ReverseEdges,
) -> Vec<BTreeSet<usize>> {
    let mut by_obs: BTreeMap<StateObservation, BTreeSet<usize>> = BTreeMap::new();
    for (idx, state) in reachable.iter().enumerate() {
        by_obs
            .entry(lts.observations.get(state).cloned().unwrap_or_default())
            .or_default()
            .insert(idx);
    }
    let mut blocks: Vec<_> = by_obs.into_values().collect();
    let mut state_to_block = vec![0_usize; reachable.len()];
    for (bid, members) in blocks.iter().enumerate() {
        for &s in members {
            if let Some(slot) = state_to_block.get_mut(s) {
                *slot = bid;
            }
        }
    }
    let mut worklist: BTreeSet<usize> = (0..blocks.len()).collect();
    while let Some(sid) = worklist.pop_first() {
        let Some(splitter) = blocks.get(sid).cloned() else {
            continue;
        };
        for rev_map in reverse_edges {
            let mut touched: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
            for &dst in &splitter {
                for &src in rev_map.get(&dst).into_iter().flatten() {
                    if let Some(&blk) = state_to_block.get(src) {
                        touched.entry(blk).or_default().insert(src);
                    }
                }
            }
            for (target_blk, hitting) in touched {
                split_block(
                    target_blk,
                    &hitting,
                    &mut blocks,
                    &mut state_to_block,
                    &mut worklist,
                );
            }
        }
    }
    blocks
}

fn build_report(
    lts: &DeterministicLts,
    reachable: &[String],
    unreachable_states: Vec<String>,
    blocks: &[BTreeSet<usize>],
) -> MinimizationReport {
    let mut class_members: Vec<(String, Vec<String>)> = blocks
        .iter()
        .filter_map(|b| {
            let names: Vec<_> = b
                .iter()
                .filter_map(|&i| reachable.get(i).cloned())
                .collect();
            Some((names.first()?.clone(), names))
        })
        .collect();
    class_members.sort_by(|a, b| a.0.cmp(&b.0));
    let (mut state_to_representative, mut observations) = (BTreeMap::new(), BTreeMap::new());
    let (mut redundant_groups, mut states, mut terminal) = (Vec::new(), Vec::new(), Vec::new());
    for (rep, members) in class_members {
        if members.len() > 1 {
            redundant_groups.push(RedundantStateGroup {
                representative: rep.clone(),
                states: members.clone(),
            });
        }
        let obs = lts.observations.get(&rep).cloned().unwrap_or_default();
        if obs.liveness == StateLiveness::Terminal {
            terminal.push(rep.clone());
        }
        observations.insert(rep.clone(), obs);
        states.push(rep.clone());
        for m in members {
            state_to_representative.insert(m, rep.clone());
        }
    }
    let initial: Vec<_> = lts
        .initial
        .iter()
        .filter_map(|s| state_to_representative.get(s).cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut transitions = Vec::new();
    for orig in reachable {
        let Some(from_rep) = state_to_representative.get(orig) else {
            continue;
        };
        for (sig, dst) in lts.transitions.get(orig).into_iter().flatten() {
            if let Some(to_rep) = state_to_representative.get(dst) {
                transitions.push(QuotientTransition {
                    from: from_rep.clone(),
                    signature: sig.clone(),
                    to: to_rep.clone(),
                });
            }
        }
    }
    transitions.sort();
    transitions.dedup();
    MinimizationReport {
        redundant_groups,
        unreachable_states,
        quotient: MinimalMachine {
            states,
            initial,
            terminal,
            observations,
            transitions,
            state_to_representative,
        },
    }
}
