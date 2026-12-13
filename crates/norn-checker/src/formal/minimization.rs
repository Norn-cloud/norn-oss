//! Myhill-Nerode / Hopcroft state minimization for deterministic lifecycles
//! and lowered flow state machines.
//!
//! Runs exact partition refinement over reachable states to:
//! - identify indistinguishable / redundant state equivalence classes
//!   ([`RedundantStateGroup`]) for `ontologyLint`, and
//! - emit the canonical minimal quotient machine ([`MinimalMachine`]) for
//!   structural deduplication (`STRUCT-FP-1`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{Lifecycle, LifecycleOutcome, TransitionMode, TransitionTrigger};

/// Whether a state is active or absorbing / terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum StateLiveness {
    /// State may transition onward.
    #[default]
    Active,
    /// State is absorbing / terminal.
    Terminal,
}

/// Whether non-lifecycle properties are frozen in a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum StateMutability {
    /// Non-lifecycle properties remain writable.
    #[default]
    Mutable,
    /// Non-lifecycle properties are frozen.
    Immutable,
}

/// Observable classification of a state used to form the initial Myhill-Nerode
/// partition before transition-based refinement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StateObservation {
    /// Whether the state is absorbing / terminal.
    pub liveness: StateLiveness,
    /// Declared lifecycle ending outcome, when present.
    pub outcome: Option<LifecycleOutcome>,
    /// Whether non-lifecycle properties are frozen in this state.
    pub mutability: StateMutability,
    /// External event ids explicitly ignored in this state.
    pub ignored_events: BTreeSet<String>,
    /// Optional domain-specific classification tag for generic flow LTSs.
    pub tag: Option<String>,
}

/// Totally-ordered projection of [`TransitionMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TransitionModeKey {
    /// Request transition (may be refused by guards or laws).
    Request,
    /// Fact transition (never refused).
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

/// Observable transition signature distinguishing outgoing behavior during
/// partition refinement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransitionSignature {
    /// Transition identifier (or action/event label).
    pub label: String,
    /// Conjoined typed guard identities (Norn1 program fingerprints).
    pub guards: Vec<String>,
    /// Optional timer or event trigger.
    pub trigger: Option<TransitionTriggerKey>,
    /// Optional explicit transition mode (`request` vs `fact`).
    pub mode: Option<TransitionModeKey>,
    /// Optional compensating transition id.
    pub compensated_by: Option<String>,
}

impl TransitionSignature {
    /// Constructs a plain unguarded transition signature from a label.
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

/// Totally-ordered key projection of [`TransitionTrigger`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TransitionTriggerKey {
    /// Cell-clock timer trigger with canonical millisecond delay.
    Timer {
        /// Positive canonical millisecond delay string.
        millis: String,
    },
    /// External lifecycle event trigger.
    Event {
        /// Declared event identifier.
        event: String,
    },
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

/// A deterministic labeled transition system (partial DFA with rich state
/// observations) accepted by [`minimize_lts`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeterministicLts {
    /// All declared states.
    pub states: BTreeSet<String>,
    /// Initial states.
    pub initial: BTreeSet<String>,
    /// Per-state observable classification (missing entries default to
    /// [`StateObservation::default`]).
    pub observations: BTreeMap<String, StateObservation>,
    /// Deterministic partial transition function: `state -> (label -> target)`.
    pub transitions: BTreeMap<String, BTreeMap<TransitionSignature, String>>,
}

impl DeterministicLts {
    /// Lowers a declared [`norn_ir::Lifecycle`] into a [`DeterministicLts`].
    ///
    /// When `declared_states` is non-empty, those enum values seed the state
    /// universe; otherwise the universe is inferred from `initial`, `terminal`,
    /// `immutable`, `endings`, and `transitions`.
    #[must_use]
    pub fn from_lifecycle(lifecycle: &Lifecycle, declared_states: &[String]) -> Self {
        let mut states: BTreeSet<String> = declared_states.iter().cloned().collect();
        states.extend(lifecycle.initial.iter().cloned());
        states.extend(lifecycle.terminal.iter().cloned());
        states.extend(lifecycle.immutable.iter().cloned());
        for ending in &lifecycle.endings {
            states.insert(ending.state.clone());
        }
        for transition in &lifecycle.transitions {
            states.extend(transition.from.iter().cloned());
            states.insert(transition.to.clone());
        }

        let terminal_set: BTreeSet<&str> = lifecycle.terminal.iter().map(String::as_str).collect();
        let immutable_set: BTreeSet<&str> =
            lifecycle.immutable.iter().map(String::as_str).collect();
        let outcomes: BTreeMap<&str, LifecycleOutcome> = lifecycle
            .endings
            .iter()
            .map(|ending| (ending.state.as_str(), ending.outcome))
            .collect();

        let mut ignored_by_state: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for event in &lifecycle.events {
            for ignore in &event.ignored_in {
                for state in &ignore.states {
                    ignored_by_state
                        .entry(state.as_str())
                        .or_default()
                        .insert(event.id.clone());
                }
            }
        }

        let mut observations = BTreeMap::new();
        for state in &states {
            let obs = StateObservation {
                liveness: if terminal_set.contains(state.as_str()) {
                    StateLiveness::Terminal
                } else {
                    StateLiveness::Active
                },
                outcome: outcomes.get(state.as_str()).copied(),
                mutability: if immutable_set.contains(state.as_str()) {
                    StateMutability::Immutable
                } else {
                    StateMutability::Mutable
                },
                ignored_events: ignored_by_state
                    .get(state.as_str())
                    .cloned()
                    .unwrap_or_default(),
                tag: None,
            };
            observations.insert(state.clone(), obs);
        }

        let mut transitions: BTreeMap<String, BTreeMap<TransitionSignature, String>> =
            BTreeMap::new();
        for transition in &lifecycle.transitions {
            let sig = TransitionSignature {
                label: transition.id.0.clone(),
                guards: transition
                    .guards
                    .iter()
                    .map(|guard| {
                        crate::lifecycle_guard::fingerprint(guard).unwrap_or_else(|_| {
                            norn_canonical::canonical_json_of(guard).map_or_else(
                                |_| "invalid-core-guard".to_owned(),
                                |bytes| norn_canonical::hex::encode(&bytes),
                            )
                        })
                    })
                    .collect(),
                trigger: transition.trigger.as_ref().map(TransitionTriggerKey::from),
                mode: transition.mode.map(TransitionModeKey::from),
                compensated_by: transition.compensated_by.as_ref().map(|id| id.0.clone()),
            };
            for from in &transition.from {
                transitions
                    .entry(from.clone())
                    .or_default()
                    .insert(sig.clone(), transition.to.clone());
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

/// An equivalence class of two or more Myhill-Nerode indistinguishable states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedundantStateGroup {
    /// Canonical representative state name (lexicographically smallest member).
    pub representative: String,
    /// All original states in this equivalence class (sorted, length >= 2).
    pub states: Vec<String>,
}

/// A transition in the canonical minimal quotient machine.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuotientTransition {
    /// Source equivalence-class representative.
    pub from: String,
    /// Observable transition signature.
    pub signature: TransitionSignature,
    /// Target equivalence-class representative.
    pub to: String,
}

/// Canonical minimal quotient state machine produced by Hopcroft partition
/// refinement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimalMachine {
    /// Representative states of the minimal quotient (sorted).
    pub states: Vec<String>,
    /// Initial quotient states (sorted).
    pub initial: Vec<String>,
    /// Terminal quotient states (sorted).
    pub terminal: Vec<String>,
    /// Observable classification of each quotient state.
    pub observations: BTreeMap<String, StateObservation>,
    /// Quotient transitions (sorted and deduplicated).
    pub transitions: Vec<QuotientTransition>,
    /// Mapping from every reachable original state to its quotient
    /// representative.
    pub state_to_representative: BTreeMap<String, String>,
}

impl MinimalMachine {
    /// Produces a state-name-independent canonical form (`s0`, `s1`, ...) via
    /// deterministic BFS from initial states, enabling `STRUCT-FP-1` structural
    /// isomorphism comparisons across differently named lifecycles.
    #[must_use]
    pub fn canonical_isomorphism_form(&self) -> Self {
        let mut adj: BTreeMap<&str, Vec<(&TransitionSignature, &str)>> = BTreeMap::new();
        for tr in &self.transitions {
            adj.entry(tr.from.as_str())
                .or_default()
                .push((&tr.signature, tr.to.as_str()));
        }
        for edges in adj.values_mut() {
            edges.sort();
        }

        let mut rename: BTreeMap<String, String> = BTreeMap::new();
        let mut queue = VecDeque::new();
        for init in &self.initial {
            if !rename.contains_key(init) {
                let id = format!("s{}", rename.len());
                rename.insert(init.clone(), id);
                queue.push_back(init.as_str());
            }
        }
        while let Some(cur) = queue.pop_front() {
            if let Some(edges) = adj.get(cur) {
                for &(_sig, dst) in edges {
                    if !rename.contains_key(dst) {
                        let id = format!("s{}", rename.len());
                        rename.insert(dst.to_owned(), id);
                        queue.push_back(dst);
                    }
                }
            }
        }
        for state in &self.states {
            if !rename.contains_key(state) {
                let id = format!("s{}", rename.len());
                rename.insert(state.clone(), id);
            }
        }

        let map_name =
            |name: &String| -> String { rename.get(name).cloned().unwrap_or_else(|| name.clone()) };
        let mut states: Vec<String> = self.states.iter().map(map_name).collect();
        states.sort();
        let mut initial: Vec<String> = self.initial.iter().map(map_name).collect();
        initial.sort();
        let mut terminal: Vec<String> = self.terminal.iter().map(map_name).collect();
        terminal.sort();
        let observations = self
            .observations
            .iter()
            .map(|(k, v)| (map_name(k), v.clone()))
            .collect();
        let mut transitions: Vec<QuotientTransition> = self
            .transitions
            .iter()
            .map(|tr| QuotientTransition {
                from: map_name(&tr.from),
                signature: tr.signature.clone(),
                to: map_name(&tr.to),
            })
            .collect();
        transitions.sort();
        transitions.dedup();
        let state_to_representative = self
            .state_to_representative
            .iter()
            .map(|(orig, rep)| (orig.clone(), map_name(rep)))
            .collect();

        Self {
            states,
            initial,
            terminal,
            observations,
            transitions,
            state_to_representative,
        }
    }
}

/// Full report returned by [`minimize_lifecycle`] and [`minimize_lts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimizationReport {
    /// Equivalence classes containing more than one indistinguishable state.
    pub redundant_groups: Vec<RedundantStateGroup>,
    /// Declared states unreachable from any initial state.
    pub unreachable_states: Vec<String>,
    /// Canonical minimal quotient state machine over reachable states.
    pub quotient: MinimalMachine,
}

impl MinimizationReport {
    /// Returns `true` when the machine has no redundant equivalent states and
    /// no unreachable declared states.
    #[must_use]
    pub fn is_minimal(&self) -> bool {
        self.redundant_groups.is_empty() && self.unreachable_states.is_empty()
    }
}

/// Runs Myhill-Nerode / Hopcroft partition refinement on a declared
/// [`norn_ir::Lifecycle`].
#[must_use]
pub fn minimize_lifecycle(lifecycle: &Lifecycle, declared_states: &[String]) -> MinimizationReport {
    let lts = DeterministicLts::from_lifecycle(lifecycle, declared_states);
    minimize_lts(&lts)
}

/// Runs exact Hopcroft partition refinement on a [`DeterministicLts`].
#[must_use]
pub fn minimize_lts(lts: &DeterministicLts) -> MinimizationReport {
    let reachable = compute_reachable(lts);
    let unreachable_states: Vec<String> = lts
        .states
        .iter()
        .filter(|s| !reachable.contains(*s))
        .cloned()
        .collect();

    let reachable_vec: Vec<String> = reachable.iter().cloned().collect();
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

    let state_index: BTreeMap<&str, usize> = reachable_vec
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();

    let (alphabet, reverse_edges) = build_reverse_transitions(lts, &reachable_vec, &state_index);
    let blocks = hopcroft_refine(lts, &reachable_vec, alphabet.len(), &reverse_edges);
    build_report(lts, &reachable_vec, unreachable_states, &blocks)
}

fn compute_reachable(lts: &DeterministicLts) -> BTreeSet<String> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for init in &lts.initial {
        if lts.states.contains(init) && visited.insert(init.clone()) {
            queue.push_back(init.clone());
        }
    }
    while let Some(state) = queue.pop_front() {
        if let Some(edges) = lts.transitions.get(&state) {
            for target in edges.values() {
                if lts.states.contains(target) && visited.insert(target.clone()) {
                    queue.push_back(target.clone());
                }
            }
        }
    }
    visited
}

type ReverseEdges = Vec<BTreeMap<usize, Vec<usize>>>;

fn build_reverse_transitions(
    lts: &DeterministicLts,
    reachable: &[String],
    state_index: &BTreeMap<&str, usize>,
) -> (Vec<TransitionSignature>, ReverseEdges) {
    let mut sig_to_id: BTreeMap<TransitionSignature, usize> = BTreeMap::new();
    let mut alphabet: Vec<TransitionSignature> = Vec::new();
    for state in reachable {
        if let Some(edges) = lts.transitions.get(state) {
            for sig in edges.keys() {
                if !sig_to_id.contains_key(sig) {
                    let id = alphabet.len();
                    sig_to_id.insert(sig.clone(), id);
                    alphabet.push(sig.clone());
                }
            }
        }
    }

    let mut reverse_edges: ReverseEdges = vec![BTreeMap::new(); alphabet.len()];
    for (src_idx, state) in reachable.iter().enumerate() {
        if let Some(edges) = lts.transitions.get(state) {
            for (sig, dst) in edges {
                if let (Some(&sym_id), Some(&dst_idx)) =
                    (sig_to_id.get(sig), state_index.get(dst.as_str()))
                    && let Some(map) = reverse_edges.get_mut(sym_id)
                {
                    map.entry(dst_idx).or_default().push(src_idx);
                }
            }
        }
    }
    (alphabet, reverse_edges)
}

/// Hopcroft's partition refinement generalized for partial deterministic LTSs.
///
/// Every initial observation block is enqueued in the worklist `W` so states
/// lacking an outgoing edge on a symbol are split from states having one.
fn hopcroft_refine(
    lts: &DeterministicLts,
    reachable: &[String],
    num_symbols: usize,
    reverse_edges: &ReverseEdges,
) -> Vec<BTreeSet<usize>> {
    let mut by_obs: BTreeMap<StateObservation, BTreeSet<usize>> = BTreeMap::new();
    for (idx, state) in reachable.iter().enumerate() {
        let obs = lts.observations.get(state).cloned().unwrap_or_default();
        by_obs.entry(obs).or_default().insert(idx);
    }

    let mut blocks: Vec<BTreeSet<usize>> = by_obs.into_values().collect();
    let mut state_to_block: Vec<usize> = vec![0; reachable.len()];
    for (block_id, members) in blocks.iter().enumerate() {
        for &state_idx in members {
            if let Some(slot) = state_to_block.get_mut(state_idx) {
                *slot = block_id;
            }
        }
    }

    let mut worklist: BTreeSet<usize> = (0..blocks.len()).collect();

    while let Some(splitter_id) = worklist.pop_first() {
        let Some(splitter_members) = blocks.get(splitter_id).cloned() else {
            continue;
        };
        for sym_id in 0..num_symbols {
            let Some(rev_map) = reverse_edges.get(sym_id) else {
                continue;
            };
            let mut touched_by_block: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            for &dst in &splitter_members {
                if let Some(preds) = rev_map.get(&dst) {
                    for &src in preds {
                        if let Some(&blk) = state_to_block.get(src) {
                            touched_by_block.entry(blk).or_default().push(src);
                        }
                    }
                }
            }

            for (target_blk, mut hitting) in touched_by_block {
                hitting.sort_unstable();
                hitting.dedup();
                let Some(existing_len) = blocks.get(target_blk).map(BTreeSet::len) else {
                    continue;
                };
                if hitting.is_empty() || hitting.len() == existing_len {
                    continue;
                }
                let new_blk_id = blocks.len();
                let mut new_members = BTreeSet::new();
                if let Some(target_set) = blocks.get_mut(target_blk) {
                    for state_idx in hitting {
                        target_set.remove(&state_idx);
                        new_members.insert(state_idx);
                    }
                }
                for &state_idx in &new_members {
                    if let Some(slot) = state_to_block.get_mut(state_idx) {
                        *slot = new_blk_id;
                    }
                }
                let remaining_len = blocks.get(target_blk).map_or(0, BTreeSet::len);
                let new_len = new_members.len();
                blocks.push(new_members);

                if worklist.contains(&target_blk) || new_len <= remaining_len {
                    worklist.insert(new_blk_id);
                } else {
                    worklist.insert(target_blk);
                }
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
    let mut class_members: Vec<(String, Vec<String>)> = Vec::new();
    for block in blocks {
        let mut names: Vec<String> = block
            .iter()
            .filter_map(|&idx| reachable.get(idx).cloned())
            .collect();
        names.sort();
        if let Some(rep) = names.first().cloned() {
            class_members.push((rep, names));
        }
    }
    class_members.sort_by(|a, b| a.0.cmp(&b.0));

    let mut state_to_representative = BTreeMap::new();
    let mut redundant_groups = Vec::new();
    let mut states = Vec::new();
    let mut observations = BTreeMap::new();
    let mut terminal = Vec::new();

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
        for member in members {
            state_to_representative.insert(member, rep.clone());
        }
    }

    let mut initial: Vec<String> = lts
        .initial
        .iter()
        .filter_map(|s| state_to_representative.get(s).cloned())
        .collect();
    initial.sort();
    initial.dedup();
    terminal.sort();
    terminal.dedup();

    let mut transitions = Vec::new();
    for orig in reachable {
        let Some(from_rep) = state_to_representative.get(orig) else {
            continue;
        };
        if let Some(edges) = lts.transitions.get(orig) {
            for (sig, dst) in edges {
                if let Some(to_rep) = state_to_representative.get(dst) {
                    transitions.push(QuotientTransition {
                        from: from_rep.clone(),
                        signature: sig.clone(),
                        to: to_rep.clone(),
                    });
                }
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
