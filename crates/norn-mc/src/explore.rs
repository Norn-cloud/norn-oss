use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
use norn_ir::{ConsumptionMode, PropertyId};

use crate::bitset::BitSet;
use crate::compact::{CompactLayout, hash_words};
use crate::compact_core::{reserve_state, same_state};
use crate::liveness;
use crate::model::{
    FairnessMode, FieldValue, McConfig, McError, McModel, TransitionModel, binding,
};
use crate::por;
use crate::state::{
    CompiledAction, CompiledLaw, CompiledTick, CompiledTimer, McState, action_enabled, fire_action,
    fire_tick, fire_timer, fresh, law_violation, law_violation_subset, settled, tick_enabled,
    timer_enabled, undischarged,
};
use crate::trace::{
    CounterexampleTrace, Property, StepLabel, TraceStep, ViolationKind, hops_trace, replay_compiled,
};

#[derive(Debug)]
pub(crate) enum Step<'m> {
    Action(CompiledAction<'m>),
    Tick(CompiledTick<'m>),
    Timer(CompiledTimer<'m>),
}

#[derive(Debug)]
pub(crate) struct Compiled<'m> {
    pub(crate) model: &'m McModel,
    pub(crate) steps: Vec<Step<'m>>,
    pub(crate) laws: Vec<CompiledLaw<'m>>,
    constraint_laws: BitSet,
    pub(crate) steps_by_component: Vec<Vec<usize>>,
    pub(crate) laws_by_step: Vec<Vec<usize>>,
    pub(crate) visible: BitSet,
    pub(crate) linear: BTreeSet<ClaimRef>,
    pub(crate) linear_obj_ids: Vec<(usize, ClaimRef)>,
    pub(crate) layout: CompactLayout,
    pub(crate) initial: McState,
}

impl<'m> Compiled<'m> {
    pub(crate) fn new(model: &'m McModel) -> Result<Self, McError> {
        Self::with_extra_universe(model, std::iter::empty())
    }

    pub(crate) fn with_extra_universe<'a>(
        model: &'m McModel,
        extra: impl IntoIterator<Item = &'a ClaimRef>,
    ) -> Result<Self, McError> {
        model.validate()?;
        let mut initial = McState::default();
        let mut universe = BTreeSet::new();
        for (object, overrides) in &model.initial {
            initial.insert(object, fresh(model, object, Some(overrides))?);
            universe.insert(object.clone());
        }
        for object in extra {
            let _ = model.type_of(object)?;
            universe.insert(object.clone());
        }
        for action in &model.actions {
            for slot in &action.claims.produce {
                universe.insert(binding(action, slot)?.clone());
            }
        }
        let universe_vec: Vec<ClaimRef> = universe.iter().cloned().collect();
        let layout = CompactLayout::new(model, &universe_vec)?;

        let mut steps = Vec::with_capacity(model.actions.len());
        for action in &model.actions {
            steps.push(Step::Action(CompiledAction::new(model, action)?));
        }
        for object in &universe_vec {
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
        let linear: BTreeSet<ClaimRef> = universe_vec
            .iter()
            .filter(|object| {
                model
                    .type_of(object)
                    .is_ok_and(|ty| ty.consumption == ConsumptionMode::Linear)
            })
            .cloned()
            .collect();
        let linear_obj_ids: Vec<(usize, ClaimRef)> = linear
            .iter()
            .filter_map(|claim| layout.object_id(claim).map(|id| (id, claim.clone())))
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
        let mut steps_by_component: Vec<Vec<usize>> = vec![Vec::new(); component_count];
        for (step_idx, &comp) in components.iter().enumerate() {
            if let Some(bucket) = steps_by_component.get_mut(comp) {
                bucket.push(step_idx);
            }
        }
        let laws_by_step = por::laws_by_step(&frames, &law_sets);
        let laws = model.laws.iter().map(CompiledLaw::new).collect();
        Ok(Self {
            model,
            steps,
            laws,
            constraint_laws: BitSet::empty(),
            steps_by_component,
            laws_by_step,
            visible,
            linear,
            linear_obj_ids,
            layout,
            initial,
        })
    }

    pub(crate) fn materialize_initial(
        &self,
        overrides: &BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>,
    ) -> Result<McState, McError> {
        let mut state = McState::default();
        for (object, field_overrides) in overrides {
            for (property, value) in field_overrides {
                if !self.model.domain(object, property)?.admits(value) {
                    return Err(McError::Invalid(format!("initial {}", property.0)));
                }
            }
            state.insert(object, fresh(self.model, object, Some(field_overrides))?);
        }
        Ok(state)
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

#[derive(Debug)]
pub struct PreparedModel<'m> {
    compiled: Compiled<'m>,
}

impl<'m> PreparedModel<'m> {
    pub fn new(model: &'m McModel) -> Result<Self, McError> {
        Ok(Self {
            compiled: Compiled::new(model)?,
        })
    }

    pub fn with_universe<'a>(
        model: &'m McModel,
        extra: impl IntoIterator<Item = &'a ClaimRef>,
    ) -> Result<Self, McError> {
        Ok(Self {
            compiled: Compiled::with_extra_universe(model, extra)?,
        })
    }

    #[must_use]
    pub fn constrain_successors_to_laws(mut self, is_constraint: impl Fn(&str) -> bool) -> Self {
        let mut constraints = BitSet::empty();
        for (index, law) in self.compiled.model.laws.iter().enumerate() {
            if is_constraint(law.name()) {
                constraints.insert(index);
            }
        }
        self.compiled.constraint_laws = constraints;
        self
    }

    pub fn initial_violation(
        &self,
        initial_overrides: &BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>,
    ) -> Result<Option<Property>, McError> {
        let initial = self.compiled.materialize_initial(initial_overrides)?;
        Ok(law_violation(&self.compiled.laws, &initial))
    }

    pub fn check_initial(
        &self,
        initial_overrides: &BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>,
        config: &McConfig,
        safety_before_stuck: bool,
    ) -> Result<McReport, McError> {
        if !self.compiled.layout.contains_all(initial_overrides.keys()) {
            let mut compiled =
                Compiled::with_extra_universe(self.compiled.model, initial_overrides.keys())?;
            compiled
                .constraint_laws
                .clone_from(&self.compiled.constraint_laws);
            let initial = compiled.materialize_initial(initial_overrides)?;
            return run_compiled(&compiled, initial, config, safety_before_stuck);
        }
        let initial = self.compiled.materialize_initial(initial_overrides)?;
        run_compiled(&self.compiled, initial, config, safety_before_stuck)
    }

    pub fn replay_trace(&self, trace: &CounterexampleTrace) -> Result<(), McError> {
        let objects = trace.initial.objects.iter().flat_map(|(ty, instances)| {
            instances.keys().map(move |id| ClaimRef {
                object_type: ty.clone(),
                object_id: id.clone(),
            })
        });
        let extra: Vec<_> = objects
            .filter(|claim| self.compiled.layout.object_id(claim).is_none())
            .collect();
        if extra.is_empty() {
            return replay_compiled(&self.compiled, trace, false);
        }
        let compiled = Compiled::with_extra_universe(self.compiled.model, &extra)?;
        replay_compiled(&compiled, trace, false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hop {
    pub(crate) from: usize,
    pub(crate) step: usize,
    pub(crate) to: usize,
}

#[derive(Debug)]
pub(crate) struct Graph {
    arena: Vec<u64>,
    words_per_state: usize,
    state_count: usize,
    parent: Vec<Option<Hop>>,
    depth: Vec<usize>,
    track_edges: bool,
    edges: Vec<Vec<(usize, usize)>>,
    edge_count: usize,
    enabled: Vec<BitSet>,
}

impl Graph {
    fn new(words_per_state: usize, track_edges: bool) -> Self {
        Self {
            arena: Vec::new(),
            words_per_state,
            state_count: 0,
            parent: Vec::new(),
            depth: Vec::new(),
            track_edges,
            edges: Vec::new(),
            edge_count: 0,
            enabled: Vec::new(),
        }
    }

    fn push(
        &mut self,
        words: &[u64],
        parent: Option<Hop>,
        depth: usize,
        track_enabled: bool,
    ) -> usize {
        let node = self.state_count;
        self.arena.extend_from_slice(words);
        self.state_count = self.state_count.saturating_add(1);
        self.parent.push(parent);
        self.depth.push(depth);
        if self.track_edges {
            self.edges.push(Vec::new());
        }
        if track_enabled {
            self.enabled.push(BitSet::empty());
        }
        node
    }

    fn push_edge(&mut self, from: usize, step: usize, to: usize) {
        self.edge_count = self.edge_count.saturating_add(1);
        if self.track_edges
            && let Some(edges) = self.edges.get_mut(from)
        {
            edges.push((step, to));
        }
    }

    pub(crate) const fn len(&self) -> usize {
        self.state_count
    }

    pub(crate) fn words(&self, node: usize) -> &[u64] {
        let start = node.saturating_mul(self.words_per_state);
        self.arena
            .get(start..start.saturating_add(self.words_per_state))
            .unwrap_or(&[])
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

    fn get(
        &self,
        arena: &[u64],
        words_per_state: usize,
        words: &[u64],
        hash: u64,
    ) -> Option<usize> {
        let mask = self.slots.len().saturating_sub(1);
        let mut idx = Self::slot_index(hash, mask);
        for _ in 0..self.slots.len() {
            let &(slot_hash, occupant) = self.slots.get(idx)?;
            let nz = occupant?;
            let node = nz.get().saturating_sub(1);
            let start = node.saturating_mul(words_per_state);
            if let Some(stored) = arena.get(start..start.saturating_add(words_per_state))
                && same_state(slot_hash, hash, stored, words)
            {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McStats {
    pub states_explored: usize,
    pub edges_explored: usize,
    pub max_depth_reached: usize,
    pub por_applied: bool,
    pub depth_truncated: bool,
}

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

enum StepError {
    Refused(usize, Property),
    Encoding(McError),
}

struct Successor {
    step: usize,
    violation: Option<Property>,
    words: Vec<u64>,
    hash: u64,
    existing: Option<usize>,
}

struct Search<'c, 'm> {
    compiled: &'c Compiled<'m>,
    initial: McState,
    config: McConfig,
    por: bool,
    safety_before_stuck: bool,
    first_stuck: Option<(usize, ViolationKind, Property)>,
    depth_truncated: bool,
    graph: Graph,
    index: StateIndex,
    scratch_writes: Vec<FieldValue>,
    scratch_successors: Vec<Successor>,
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
    initial: &McState,
    graph: &Graph,
    node: usize,
    refused: Option<usize>,
    kind: ViolationKind,
    property: Property,
) -> Result<Explored, McError> {
    let mut trace = hops_trace(
        compiled,
        initial,
        graph,
        &graph.path_to(node),
        kind,
        property,
    )?;
    if let Some(step) = refused {
        trace.steps.push(compiled.trace_step(step, None));
    }
    Ok(Explored::Violation(Box::new(trace)))
}

impl Search<'_, '_> {
    fn track_enabled(&self) -> bool {
        self.config.fairness != FairnessMode::None
    }

    fn fire_step(&mut self, state: &McState, step: usize) -> Result<Option<Successor>, StepError> {
        let refused = |fault| StepError::Refused(step, fault);
        if !self.compiled.enabled(state, step).map_err(refused)? {
            return Ok(None);
        }
        let next = self
            .compiled
            .fire_with_scratch(state, step, &mut self.scratch_writes)
            .map_err(refused)?;
        let affected = self
            .compiled
            .laws_by_step
            .get(step)
            .map_or(&[][..], Vec::as_slice);
        let check = |constraints: bool| {
            let indices = affected
                .iter()
                .copied()
                .filter(|&i| self.compiled.constraint_laws.has(i) == constraints);
            law_violation_subset(&self.compiled.laws, indices, &next)
        };
        let mut violation = check(false);
        if violation.is_none() && !self.compiled.constraint_laws.is_empty() {
            violation = check(true);
            if matches!(violation, Some(Property::Law { .. })) {
                return Ok(None);
            }
        }
        let words = self
            .compiled
            .layout
            .encode(&next)
            .map_err(StepError::Encoding)?;
        let hash = hash_words(&words);
        let existing = self
            .index
            .get(&self.graph.arena, self.graph.words_per_state, &words, hash);
        Ok(Some(Successor {
            step,
            violation,
            words,
            hash,
            existing,
        }))
    }

    fn collect_all_successors(&mut self, state: &McState) -> Result<(), StepError> {
        self.scratch_successors.clear();
        for step in 0..self.compiled.steps.len() {
            if let Some(succ) = self.fire_step(state, step)? {
                self.scratch_successors.push(succ);
            }
        }
        Ok(())
    }

    fn collect_por_successors(&mut self, state: &McState) -> Result<(), StepError> {
        self.scratch_successors.clear();
        let comp_count = self.compiled.steps_by_component.len();
        for comp in 0..comp_count {
            let start_idx = self.scratch_successors.len();
            let mut reducible = true;
            let step_count = self
                .compiled
                .steps_by_component
                .get(comp)
                .map_or(0, Vec::len);
            for pos in 0..step_count {
                let Some(&step) = self
                    .compiled
                    .steps_by_component
                    .get(comp)
                    .and_then(|steps| steps.get(pos))
                else {
                    continue;
                };
                if let Some(succ) = self.fire_step(state, step)? {
                    if succ.violation.is_some() {
                        self.scratch_successors.push(succ);
                        return Ok(());
                    }
                    if succ.existing.is_some() || self.compiled.visible.has(step) {
                        reducible = false;
                    }
                    self.scratch_successors.push(succ);
                }
            }
            if self.scratch_successors.len() > start_idx && reducible {
                if start_idx > 0 {
                    self.scratch_successors.drain(..start_idx);
                }
                return Ok(());
            }
        }
        Ok(())
    }

    fn expand(&mut self, node: usize) -> Result<Option<Explored>, McError> {
        let state = self.compiled.layout.decode(self.graph.words(node))?;
        let depth = self.graph.depth(node);
        let use_lazy_por = self.por && depth < self.config.max_depth;
        let collected = if use_lazy_por {
            self.collect_por_successors(&state)
        } else {
            self.collect_all_successors(&state)
        };
        if let Err(error) = collected {
            let (step, fault) = match error {
                StepError::Encoding(error) => return Err(error),
                StepError::Refused(step, fault) => (step, fault),
            };
            return build_violation(
                self.compiled,
                &self.initial,
                &self.graph,
                node,
                Some(step),
                ViolationKind::Safety,
                fault,
            )
            .map(Some);
        }
        if self.scratch_successors.is_empty()
            && let Some((kind, property)) = stuck(self.compiled, &state)
        {
            if self.safety_before_stuck {
                if self.first_stuck.is_none() {
                    self.first_stuck = Some((node, kind, property));
                }
                return Ok(None);
            }
            return build_violation(
                self.compiled,
                &self.initial,
                &self.graph,
                node,
                None,
                kind,
                property,
            )
            .map(Some);
        }
        if let Some(enabled) = self.graph.enabled.get_mut(node) {
            for succ in &self.scratch_successors {
                enabled.insert(succ.step);
            }
        }
        if depth >= self.config.max_depth {
            let has_more = !self.scratch_successors.is_empty();
            self.scratch_successors.clear();
            return Ok(has_more.then_some(Explored::Done { complete: false }));
        }
        let track_enabled = self.track_enabled();
        let mut drained = Vec::new();
        std::mem::swap(&mut drained, &mut self.scratch_successors);
        for succ in drained {
            let target = if let Some(target) = succ.existing.or_else(|| {
                self.index.get(
                    &self.graph.arena,
                    self.graph.words_per_state,
                    &succ.words,
                    succ.hash,
                )
            }) {
                target
            } else {
                let Some(slot) = reserve_state(self.graph.len(), self.config.max_states) else {
                    return Ok(Some(Explored::Budget));
                };
                let hop = Hop {
                    from: node,
                    step: succ.step,
                    to: slot,
                };
                self.index.insert(succ.hash, hop.to);
                self.graph.push(
                    &succ.words,
                    Some(hop),
                    depth.saturating_add(1),
                    track_enabled,
                );
                if let Some(property) = succ.violation {
                    return build_violation(
                        self.compiled,
                        &self.initial,
                        &self.graph,
                        hop.to,
                        None,
                        ViolationKind::Safety,
                        property,
                    )
                    .map(Some);
                }
                hop.to
            };
            self.graph.push_edge(node, succ.step, target);
        }
        Ok(None)
    }

    fn run(&mut self) -> Result<Explored, McError> {
        let Some(root) = reserve_state(self.graph.len(), self.config.max_states) else {
            return Ok(Explored::Budget);
        };
        let words = self.compiled.layout.encode(&self.initial)?;
        self.index.insert(hash_words(&words), root);
        let law = law_violation(&self.compiled.laws, &self.initial);
        let track_enabled = self.track_enabled();
        self.graph.push(&words, None, 0, track_enabled);
        if let Some(property) = law {
            return build_violation(
                self.compiled,
                &self.initial,
                &self.graph,
                0,
                None,
                ViolationKind::Safety,
                property,
            );
        }

        let mut node = 0;
        while node < self.graph.len() {
            match self.expand(node)? {
                Some(Explored::Done { complete: false }) => self.depth_truncated = true,
                Some(found @ (Explored::Violation(_) | Explored::Budget)) => return Ok(found),
                Some(Explored::Done { complete: true }) | None => {}
            }
            node = node.saturating_add(1);
        }
        if let Some((stuck_node, kind, property)) = self.first_stuck.take() {
            return build_violation(
                self.compiled,
                &self.initial,
                &self.graph,
                stuck_node,
                None,
                kind,
                property,
            );
        }
        Ok(Explored::Done {
            complete: !self.depth_truncated,
        })
    }
}

fn run_compiled(
    compiled: &Compiled<'_>,
    initial: McState,
    config: &McConfig,
    safety_before_stuck: bool,
) -> Result<McReport, McError> {
    let por = config.enable_por && config.fairness == FairnessMode::None;
    let track_edges = !compiled.linear.is_empty();
    let words_per_state = compiled.layout.words_per_state();
    let mut search = Search {
        compiled,
        initial,
        config: *config,
        por,
        safety_before_stuck,
        first_stuck: None,
        depth_truncated: false,
        graph: Graph::new(words_per_state, track_edges),
        index: StateIndex::new(),
        scratch_writes: Vec::new(),
        scratch_successors: Vec::new(),
    };
    let explored = search.run()?;
    let graph = search.graph;
    let initial = search.initial;
    let stats = McStats {
        states_explored: graph.len(),
        edges_explored: graph.edge_count,
        max_depth_reached: graph.depth.iter().copied().max().unwrap_or_default(),
        por_applied: por,
        depth_truncated: search.depth_truncated,
    };
    let outcome = match explored {
        Explored::Violation(trace) => McOutcome::Violation(trace),
        Explored::Budget => McOutcome::BudgetExceeded {
            states_explored: stats.states_explored,
            max_states: config.max_states,
        },
        Explored::Done { complete } => {
            match liveness::starvation(compiled, &initial, &graph, config.fairness)? {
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

pub fn check(model: &McModel, config: &McConfig) -> Result<McReport, McError> {
    let compiled = Compiled::new(model)?;
    let initial = compiled.initial.clone();
    run_compiled(&compiled, initial, config, false)
}

#[cfg(test)]
mod generated;
