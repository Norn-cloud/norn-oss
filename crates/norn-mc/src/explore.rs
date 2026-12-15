//! Breadth-first explicit-state exploration under explicit bounds.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use norn_ir::ConsumptionMode;
use norn_ir::v2::claims::{ClaimDelta, ClaimRef};

use crate::bitset::BitSet;
use crate::liveness;
use crate::model::{
    FairnessMode, FieldValue, McConfig, McError, McModel, TransitionModel, binding,
};
use crate::por::{self, CompBucket};
use crate::state::{
    CompiledAction, CompiledLaw, CompiledTick, CompiledTimer, McState, action_enabled,
    canonical_hash, fire_action, fire_tick, fire_timer, fresh, law_violation, settled,
    tick_enabled, timer_enabled, undischarged,
};
use crate::trace::{
    CounterexampleTrace, Property, StepLabel, TraceStep, ViolationKind, hops_trace,
};

/// One ground step of the compiled model.
#[derive(Debug)]
pub(crate) enum Step<'m> {
    Action(CompiledAction<'m>),
    Tick(CompiledTick<'m>),
    Timer(CompiledTimer<'m>),
}

/// A model with its ground steps, their independence components and
/// visibility, its linear claims and its initial state.
#[derive(Debug)]
pub(crate) struct Compiled<'m> {
    pub(crate) model: &'m McModel,
    pub(crate) steps: Vec<Step<'m>>,
    pub(crate) laws: Vec<CompiledLaw<'m>>,
    pub(crate) components: Vec<usize>,
    pub(crate) component_count: usize,
    pub(crate) visible: BitSet,
    pub(crate) linear: BTreeSet<ClaimRef>,
    pub(crate) initial: McState,
}

impl<'m> Compiled<'m> {
    pub(crate) fn new(model: &'m McModel) -> Result<Self, McError> {
        model.validate()?;
        let mut initial = McState::default();
        let mut universe = BTreeSet::new();
        for (object, overrides) in &model.initial {
            initial.insert(object, fresh(model, object, Some(overrides))?);
            universe.insert(object.clone());
        }
        for action in &model.actions {
            for slot in &action.claims.produce {
                universe.insert(binding(action, slot)?.clone());
            }
        }
        let mut steps = Vec::with_capacity(model.actions.len());
        for action in &model.actions {
            steps.push(Step::Action(CompiledAction::new(model, action)?));
        }
        for object in &universe {
            let Some(lifecycle) = model.lifecycle_of(object) else {
                continue;
            };
            let timers: Vec<(&TransitionModel, u32)> = lifecycle
                .transitions
                .iter()
                .filter_map(|transition| transition.timer_ticks.map(|ticks| (transition, ticks)))
                .collect();
            if !timers.is_empty() {
                steps.push(Step::Tick(CompiledTick::new(object.clone(), lifecycle)));
                steps.extend(timers.into_iter().map(|(timer, ticks)| {
                    Step::Timer(CompiledTimer::new(object.clone(), lifecycle, timer, ticks))
                }));
            }
        }
        let linear: BTreeSet<ClaimRef> = universe
            .into_iter()
            .filter(|object| {
                model
                    .type_of(object)
                    .is_ok_and(|ty| ty.consumption == ConsumptionMode::Linear)
            })
            .collect();
        let frames = steps
            .iter()
            .map(|step| por::ground(model, step))
            .collect::<Result<Vec<_>, _>>()?;
        let law_sets: Vec<_> = model.laws.iter().map(por::law_locs).collect();
        let mut visible = BitSet::empty();
        for (step_idx, frame) in frames.iter().enumerate() {
            if !frame.claims.is_disjoint(&linear) {
                visible.insert(step_idx);
            }
        }
        let (components, component_count) = por::components(&frames, &law_sets);
        let laws = model.laws.iter().map(CompiledLaw::new).collect();
        Ok(Self {
            model,
            steps,
            laws,
            components,
            component_count,
            visible,
            linear,
            initial,
        })
    }

    pub(crate) fn label(&self, step: usize) -> Option<StepLabel> {
        Some(match self.steps.get(step)? {
            Step::Action(compiled) => StepLabel::Action {
                name: compiled.action.name.clone(),
            },
            Step::Tick(tick) => StepLabel::Tick {
                object: tick.object.clone(),
            },
            Step::Timer(timer) => StepLabel::Timer {
                object: timer.object.clone(),
                transition: timer.transition.id.clone(),
            },
        })
    }

    pub(crate) fn step_id(&self, label: &StepLabel) -> Option<usize> {
        self.steps.iter().position(|step| match (step, label) {
            (Step::Action(compiled), StepLabel::Action { name }) => compiled.action.name == *name,
            (Step::Tick(tick), StepLabel::Tick { object }) => tick.object == *object,
            (Step::Timer(timer), StepLabel::Timer { object, transition }) => {
                timer.object == *object && timer.transition.id == *transition
            }
            _ => false,
        })
    }

    pub(crate) fn enabled(&self, state: &McState, step: usize) -> Result<bool, Property> {
        match self.steps.get(step) {
            Some(Step::Action(action)) => action_enabled(action, state),
            Some(Step::Tick(tick)) => Ok(tick_enabled(tick, state)),
            Some(Step::Timer(timer)) => Ok(timer_enabled(timer, state)),
            None => Ok(false),
        }
    }

    pub(crate) fn fire_with_scratch(
        &self,
        state: &McState,
        step: usize,
        scratch: &mut Vec<FieldValue>,
    ) -> Result<McState, Property> {
        match self.steps.get(step) {
            Some(Step::Action(action)) => fire_action(action, state, scratch),
            Some(Step::Tick(tick)) => Ok(fire_tick(state, &tick.object)),
            Some(Step::Timer(timer)) => Ok(fire_timer(state, timer)),
            None => Ok(state.clone()),
        }
    }

    pub(crate) fn fire(&self, state: &McState, step: usize) -> Result<McState, Property> {
        let mut scratch = Vec::new();
        self.fire_with_scratch(state, step, &mut scratch)
    }

    pub(crate) fn trace_step(&self, step: usize, after: Option<McState>) -> TraceStep {
        let mut claim_delta = ClaimDelta::default();
        let mut released = BTreeSet::new();
        let label = self.label(step).unwrap_or_else(|| StepLabel::Action {
            name: String::new(),
        });
        if let Some(Step::Action(compiled)) = self.steps.get(step) {
            let action = compiled.action;
            let refs = |slots: &BTreeSet<String>| -> BTreeSet<ClaimRef> {
                slots
                    .iter()
                    .filter_map(|slot| action.bindings.get(slot).cloned())
                    .collect()
            };
            claim_delta.consume = refs(&action.claims.consume);
            claim_delta.produce = refs(&action.claims.produce);
            claim_delta.pin = refs(&action.claims.pin);
            released = refs(&action.claims.release);
        }
        TraceStep {
            label,
            claim_delta,
            released,
            after,
        }
    }
}

/// One explored edge: `from --step--> to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hop {
    pub(crate) from: usize,
    pub(crate) step: usize,
    pub(crate) to: usize,
}

/// The explored graph: states in discovery order, BFS parents and depths,
/// explored edges, and enabled steps of each expanded state when fairness runs.
#[derive(Debug, Default)]
pub(crate) struct Graph {
    states: Vec<McState>,
    parent: Vec<Option<Hop>>,
    depth: Vec<usize>,
    edges: Vec<Vec<(usize, usize)>>,
    enabled: Vec<BitSet>,
}

impl Graph {
    fn push(
        &mut self,
        state: McState,
        parent: Option<Hop>,
        depth: usize,
        track_enabled: bool,
    ) -> usize {
        let node = self.states.len();
        self.states.push(state);
        self.parent.push(parent);
        self.depth.push(depth);
        self.edges.push(Vec::new());
        if track_enabled {
            self.enabled.push(BitSet::empty());
        }
        node
    }

    pub(crate) fn len(&self) -> usize {
        self.states.len()
    }

    pub(crate) fn state(&self, node: usize) -> Option<&McState> {
        self.states.get(node)
    }

    pub(crate) fn depth(&self, node: usize) -> usize {
        self.depth.get(node).copied().unwrap_or(usize::MAX)
    }

    pub(crate) fn edges(&self, node: usize) -> &[(usize, usize)] {
        self.edges.get(node).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn enabled(&self, node: usize) -> Option<&BitSet> {
        self.enabled.get(node)
    }

    /// The BFS-tree path from the initial state to `node`.
    pub(crate) fn path_to(&self, node: usize) -> Vec<Hop> {
        let mut hops = Vec::new();
        let mut at = node;
        while let Some(Some(hop)) = self.parent.get(at) {
            hops.push(*hop);
            at = hop.from;
        }
        hops.reverse();
        hops
    }
}

/// Deterministic open-addressed index mapping canonical states to node ids
/// without cloning [`McState`] keys.
struct StateIndex {
    slots: Vec<(u64, Option<NonZeroUsize>)>,
    len: usize,
}

impl StateIndex {
    fn new() -> Self {
        Self {
            slots: vec![(0, None); 64],
            len: 0,
        }
    }

    fn slot_index(hash: u64, mask: usize) -> usize {
        usize::try_from(hash & u64::try_from(mask).unwrap_or(0)).unwrap_or(0)
    }

    fn get(&self, states: &[McState], state: &McState, hash: u64) -> Option<usize> {
        let mask = self.slots.len().saturating_sub(1);
        let mut idx = Self::slot_index(hash, mask);
        for _ in 0..self.slots.len() {
            let &(slot_hash, occupant) = self.slots.get(idx)?;
            let nz = occupant?;
            let node = nz.get().saturating_sub(1);
            if slot_hash == hash && states.get(node) == Some(state) {
                return Some(node);
            }
            idx = idx.wrapping_add(1) & mask;
        }
        None
    }

    fn insert(&mut self, hash: u64, node: usize) {
        if self.len.saturating_add(1).saturating_mul(2) > self.slots.len() {
            self.grow();
        }
        let Some(nz) = NonZeroUsize::new(node.saturating_add(1)) else {
            return;
        };
        Self::place(&mut self.slots, hash, nz);
        self.len = self.len.saturating_add(1);
    }

    fn grow(&mut self) {
        let new_cap = self.slots.len().saturating_mul(2).max(64);
        let mut next = vec![(0_u64, None); new_cap];
        for &(hash, occupant) in &self.slots {
            if let Some(nz) = occupant {
                Self::place(&mut next, hash, nz);
            }
        }
        self.slots = next;
    }

    fn place(slots: &mut [(u64, Option<NonZeroUsize>)], hash: u64, nz: NonZeroUsize) {
        let mask = slots.len().saturating_sub(1);
        let mut idx = Self::slot_index(hash, mask);
        for _ in 0..slots.len() {
            let Some(slot) = slots.get_mut(idx) else {
                return;
            };
            if slot.1.is_none() {
                *slot = (hash, Some(nz));
                return;
            }
            idx = idx.wrapping_add(1) & mask;
        }
    }
}

/// The verdict of a bounded check. Only a closed state graph is
/// `VerifiedBounded`; an open one is `BoundedExhausted`, and passing
/// `max_states` is `BudgetExceeded`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McOutcome {
    VerifiedBounded {
        states_explored: usize,
        max_depth: usize,
    },
    BoundedExhausted {
        states_explored: usize,
        max_depth: usize,
    },
    BudgetExceeded {
        states_explored: usize,
        max_states: usize,
    },
    Violation(Box<CounterexampleTrace>),
}

/// What the exploration covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McStats {
    pub states_explored: usize,
    pub edges_explored: usize,
    pub max_depth_reached: usize,
    /// Whether ample sets were used; never under a fairness assumption.
    pub por_applied: bool,
}

/// A verdict and the coverage it rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McReport {
    pub outcome: McOutcome,
    pub stats: McStats,
}

enum Explored {
    Violation(Box<CounterexampleTrace>),
    Budget,
    Done { complete: bool },
}

struct Successor {
    step: usize,
    next: McState,
    hash: u64,
    existing: Option<usize>,
}

struct Search<'c, 'm> {
    compiled: &'c Compiled<'m>,
    config: McConfig,
    por: bool,
    graph: Graph,
    index: StateIndex,
    scratch_writes: Vec<FieldValue>,
    scratch_successors: Vec<Successor>,
    scratch_candidates: Vec<(usize, bool)>,
    scratch_buckets: Vec<CompBucket>,
}

fn collect_successors(
    compiled: &Compiled<'_>,
    state: &McState,
    index: &StateIndex,
    states: &[McState],
    writes: &mut Vec<FieldValue>,
    out: &mut Vec<Successor>,
) -> Result<(), (usize, Property)> {
    out.clear();
    for step in 0..compiled.steps.len() {
        let enabled = compiled
            .enabled(state, step)
            .map_err(|fault| (step, fault))?;
        if enabled {
            let next = compiled
                .fire_with_scratch(state, step, writes)
                .map_err(|fault| (step, fault))?;
            let hash = canonical_hash(&next);
            let existing = index.get(states, &next, hash);
            out.push(Successor {
                step,
                next,
                hash,
                existing,
            });
        }
    }
    Ok(())
}

fn stuck(compiled: &Compiled<'_>, state: &McState) -> Option<(ViolationKind, Property)> {
    if let Some(claim) = compiled
        .linear
        .iter()
        .find(|claim| undischarged(state, claim))
    {
        return Some((
            ViolationKind::Liveness,
            Property::Discharge {
                claim: claim.clone(),
            },
        ));
    }
    (!settled(compiled.model, state))
        .then_some((ViolationKind::Deadlock, Property::DeadlockFreedom))
}

fn build_violation(
    compiled: &Compiled<'_>,
    graph: &Graph,
    node: usize,
    refused: Option<usize>,
    kind: ViolationKind,
    property: Property,
) -> Explored {
    let mut trace = hops_trace(compiled, graph, &graph.path_to(node), kind, property);
    if let Some(step) = refused {
        trace.steps.push(compiled.trace_step(step, None));
    }
    Explored::Violation(Box::new(trace))
}

impl Search<'_, '_> {
    fn track_enabled(&self) -> bool {
        self.config.fairness != FairnessMode::None
    }

    fn expand(&mut self, node: usize) -> Option<Explored> {
        let state = self.graph.states.get(node)?;
        if let Err((step, fault)) = collect_successors(
            self.compiled,
            state,
            &self.index,
            &self.graph.states,
            &mut self.scratch_writes,
            &mut self.scratch_successors,
        ) {
            return Some(build_violation(
                self.compiled,
                &self.graph,
                node,
                Some(step),
                ViolationKind::Safety,
                fault,
            ));
        }
        if self.scratch_successors.is_empty()
            && let Some((kind, property)) = stuck(self.compiled, state)
        {
            return Some(build_violation(
                self.compiled,
                &self.graph,
                node,
                None,
                kind,
                property,
            ));
        }
        if let Some(enabled) = self.graph.enabled.get_mut(node) {
            for succ in &self.scratch_successors {
                enabled.insert(succ.step);
            }
        }
        let depth = self.graph.depth(node);
        if depth >= self.config.max_depth {
            let has_more = !self.scratch_successors.is_empty();
            self.scratch_successors.clear();
            return has_more.then_some(Explored::Done { complete: false });
        }
        let chosen = if self.por {
            self.scratch_candidates.clear();
            self.scratch_candidates.extend(
                self.scratch_successors
                    .iter()
                    .map(|succ| (succ.step, succ.existing.is_none())),
            );
            por::ample_component(
                &self.compiled.components,
                &self.compiled.visible,
                &mut self.scratch_buckets,
                &self.scratch_candidates,
            )
        } else {
            None
        };
        let track_enabled = self.track_enabled();
        for succ in self.scratch_successors.drain(..) {
            if let Some(group) = chosen
                && self.compiled.components.get(succ.step).copied() != Some(group)
            {
                continue;
            }
            let target = if let Some(target) = succ
                .existing
                .or_else(|| self.index.get(&self.graph.states, &succ.next, succ.hash))
            {
                target
            } else {
                if self.graph.len() >= self.config.max_states {
                    return Some(Explored::Budget);
                }
                let hop = Hop {
                    from: node,
                    step: succ.step,
                    to: self.graph.len(),
                };
                let law = law_violation(&self.compiled.laws, &succ.next);
                self.index.insert(succ.hash, hop.to);
                self.graph
                    .push(succ.next, Some(hop), depth.saturating_add(1), track_enabled);
                if let Some(property) = law {
                    return Some(build_violation(
                        self.compiled,
                        &self.graph,
                        hop.to,
                        None,
                        ViolationKind::Safety,
                        property,
                    ));
                }
                hop.to
            };
            if let Some(edges) = self.graph.edges.get_mut(node) {
                edges.push((succ.step, target));
            }
        }
        None
    }

    fn run(&mut self) -> Explored {
        if self.config.max_states == 0 {
            return Explored::Budget;
        }
        let initial = self.compiled.initial.clone();
        let initial_hash = canonical_hash(&initial);
        self.index.insert(initial_hash, 0);
        let law = law_violation(&self.compiled.laws, &initial);
        let track_enabled = self.track_enabled();
        self.graph.push(initial, None, 0, track_enabled);
        if let Some(property) = law {
            return build_violation(
                self.compiled,
                &self.graph,
                0,
                None,
                ViolationKind::Safety,
                property,
            );
        }
        let mut complete = true;
        let mut node = 0;
        while node < self.graph.len() {
            match self.expand(node) {
                Some(Explored::Done { complete: false }) => complete = false,
                Some(found @ (Explored::Violation(_) | Explored::Budget)) => return found,
                Some(Explored::Done { complete: true }) | None => {}
            }
            node = node.saturating_add(1);
        }
        Explored::Done { complete }
    }
}

/// Check `model` within `config`'s bounds.
///
/// Partial-order reduction applies only when `enable_por` is set and
/// `fairness` is [`FairnessMode::None`]; fairness verdicts always use the
/// full graph.
///
/// # Errors
///
/// [`McError`] when the model is malformed.
pub fn check(model: &McModel, config: &McConfig) -> Result<McReport, McError> {
    let compiled = Compiled::new(model)?;
    let por = config.enable_por && config.fairness == FairnessMode::None;
    let mut search = Search {
        compiled: &compiled,
        config: *config,
        por,
        graph: Graph::default(),
        index: StateIndex::new(),
        scratch_writes: Vec::new(),
        scratch_successors: Vec::new(),
        scratch_candidates: Vec::new(),
        scratch_buckets: vec![CompBucket::Empty; compiled.component_count],
    };
    let explored = search.run();
    let graph = search.graph;
    let stats = McStats {
        states_explored: graph.len(),
        edges_explored: graph.edges.iter().map(Vec::len).sum(),
        max_depth_reached: graph.depth.iter().copied().max().unwrap_or_default(),
        por_applied: por,
    };
    let outcome = match explored {
        Explored::Violation(trace) => McOutcome::Violation(trace),
        Explored::Budget => McOutcome::BudgetExceeded {
            states_explored: stats.states_explored,
            max_states: config.max_states,
        },
        Explored::Done { complete } => {
            match liveness::starvation(&compiled, &graph, config.fairness)? {
                Some(trace) => McOutcome::Violation(Box::new(trace)),
                None if complete => McOutcome::VerifiedBounded {
                    states_explored: stats.states_explored,
                    max_depth: stats.max_depth_reached,
                },
                None => McOutcome::BoundedExhausted {
                    states_explored: stats.states_explored,
                    max_depth: stats.max_depth_reached,
                },
            }
        }
    };
    Ok(McReport { outcome, stats })
}
