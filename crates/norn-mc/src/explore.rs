use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
use norn_ir::{ConsumptionMode, PropertyId};

use crate::bitset::BitSet;
use crate::compact::{CompactLayout, hash_words};
use crate::compact_core::{reserve_state, same_state};
use crate::liveness;
use crate::memo::MemoState;
use crate::model::{
    FairnessMode, FieldValue, McConfig, McError, McModel, TransitionModel, binding,
};
use crate::packed::PackedModel;
use crate::por;
use crate::state::{
    CompiledAction, CompiledLaw, CompiledTick, CompiledTimer, McState, action_enabled, fire_action,
    fire_tick, fire_timer, fresh, law_violation, tick_enabled, timer_enabled,
};
#[cfg(test)]
use crate::state::{settled, undischarged};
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
    pub(crate) packed: PackedModel<'m>,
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
        let laws: Vec<CompiledLaw<'m>> = model.laws.iter().map(CompiledLaw::new).collect();
        let packed = PackedModel::new(model, &layout, &steps, &laws, linear.iter().cloned())?;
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
            packed,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeadsToOutcome {
    Satisfied,
    Violated(Box<CounterexampleTrace>),
    Unknown { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadsToReport {
    pub outcome: LeadsToOutcome,
    pub stats: McStats,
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

    pub(crate) const fn compiled(&self) -> &Compiled<'m> {
        &self.compiled
    }

    pub fn check_production_trace(
        &self,
        initial_overrides: &BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>,
        events: &[crate::conformance::ObservedStep],
    ) -> Result<crate::conformance::ConformanceReport, McError> {
        let initial = self.compiled.materialize_initial(initial_overrides)?;
        Ok(crate::conformance::check_production_trace(
            &self.compiled,
            initial,
            events,
            false,
        ))
    }

    pub fn check_full_conformance(
        &self,
        initial_overrides: &BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>,
        events: &[crate::conformance::ObservedStep],
    ) -> Result<crate::conformance::ConformanceReport, McError> {
        let initial = self.compiled.materialize_initial(initial_overrides)?;
        Ok(crate::conformance::check_production_trace(
            &self.compiled,
            initial,
            events,
            true,
        ))
    }

    pub fn check_leads_to(
        &self,
        name: &str,
        bindings: &BTreeMap<String, ClaimRef>,
        trigger: &crate::model::McProgram,
        response: &crate::model::McProgram,
        config: &McConfig,
    ) -> Result<LeadsToReport, McError> {
        let initial = self.compiled.initial.clone();
        let words_per_state = self.compiled.layout.words_per_state();
        let mut memo = MemoState::for_pool(&self.compiled.packed.pool);
        let mut search = Search {
            compiled: &self.compiled,
            initial,
            config: McConfig {
                enable_por: false,
                ..*config
            },
            por: false,
            safety_before_stuck: false,
            first_stuck: None,
            depth_truncated: false,
            graph: Graph::new(words_per_state, true),
            index: StateIndex::new(),
            memo: &mut memo,
            scratch_current: vec![0_u64; words_per_state],
            scratch_next: vec![0_u64; words_per_state],
            scratch_write_codes: Vec::new(),
            scratch_succ_words: Vec::new(),
            scratch_successors: Vec::new(),
        };
        let explored = search.run()?;
        let graph = search.graph;
        let initial = search.initial;
        let max_depth_reached = graph
            .depth
            .iter()
            .copied()
            .max()
            .and_then(|d| usize::try_from(d).ok())
            .unwrap_or_default();
        let stats = McStats {
            states_explored: graph.len(),
            edges_explored: graph.edge_count,
            max_depth_reached,
            por_applied: false,
            depth_truncated: search.depth_truncated,
        };
        let spec = liveness::LeadsToSpec {
            name,
            bindings,
            trigger,
            response,
        };
        if let Some(trace) =
            liveness::leads_to(&self.compiled, &initial, &graph, &spec, config.fairness)?
        {
            return Ok(LeadsToReport {
                outcome: LeadsToOutcome::Violated(Box::new(trace)),
                stats,
            });
        }
        let outcome = match explored {
            Explored::Done { complete: true } => LeadsToOutcome::Satisfied,
            Explored::Done { complete: false } => LeadsToOutcome::Unknown {
                reason: "depth_truncated".to_owned(),
            },
            Explored::Budget => LeadsToOutcome::Unknown {
                reason: "state_budget_exceeded".to_owned(),
            },
            Explored::Violation(_) => LeadsToOutcome::Unknown {
                reason: "aborted_on_safety_violation".to_owned(),
            },
        };
        Ok(LeadsToReport { outcome, stats })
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

const NO_PARENT: u32 = u32::MAX;
const MAX_INDEXED_STATES: usize = 0xffff_fffe;

#[derive(Debug)]
pub(crate) struct Graph {
    arena: Vec<u64>,
    words_per_state: usize,
    state_count: usize,
    parent: Vec<(u32, u32)>,
    depth: Vec<u32>,
    track_edges: bool,
    edges: Vec<Vec<(usize, usize)>>,
    expanded: Vec<bool>,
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
            expanded: Vec::new(),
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
        let packed_parent = match parent {
            Some(hop) => (
                u32::try_from(hop.from).unwrap_or(NO_PARENT),
                u32::try_from(hop.step).unwrap_or(0),
            ),
            None => (NO_PARENT, 0),
        };
        self.parent.push(packed_parent);
        self.depth.push(u32::try_from(depth).unwrap_or(u32::MAX));
        if self.track_edges {
            self.edges.push(Vec::new());
            self.expanded.push(false);
        }
        if track_enabled {
            self.enabled.push(BitSet::empty());
        }
        node
    }

    fn mark_expanded(&mut self, node: usize) {
        if let Some(flag) = self.expanded.get_mut(node) {
            *flag = true;
        }
    }

    pub(crate) fn is_expanded(&self, node: usize) -> bool {
        self.expanded.get(node).copied().unwrap_or(false)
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
        self.depth
            .get(node)
            .and_then(|&d| usize::try_from(d).ok())
            .unwrap_or(usize::MAX)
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
        while let Some(&(from, step)) = self.parent.get(at) {
            if from == NO_PARENT {
                break;
            }
            let from_idx = usize::try_from(from).unwrap_or(0);
            let step_idx = usize::try_from(step).unwrap_or(0);
            hops.push(Hop {
                from: from_idx,
                step: step_idx,
                to: at,
            });
            at = from_idx;
        }
        hops.reverse();
        hops
    }
}

struct StateIndex {
    slots: Vec<(u32, u32)>,
    len: usize,
}

impl StateIndex {
    fn new() -> Self {
        Self {
            slots: vec![(0, 0); 64],
            len: 0,
        }
    }

    fn tag(hash: u64) -> u32 {
        u32::try_from(hash >> 32).unwrap_or(0)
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
        let target_tag = u64::from(Self::tag(hash));
        let mut idx = Self::slot_index(hash, mask);
        for _ in 0..self.slots.len() {
            let &(slot_tag, occupant) = self.slots.get(idx)?;
            if occupant == 0 {
                return None;
            }
            let node = usize::try_from(occupant.saturating_sub(1)).ok()?;
            let start = node.saturating_mul(words_per_state);
            if let Some(stored) = arena.get(start..start.saturating_add(words_per_state))
                && same_state(u64::from(slot_tag), target_tag, stored, words)
            {
                return Some(node);
            }
            idx = idx.wrapping_add(1) & mask;
        }
        None
    }

    fn insert(&mut self, arena: &[u64], words_per_state: usize, hash: u64, node: usize) {
        if self.len.saturating_add(1).saturating_mul(2) > self.slots.len() {
            self.grow(arena, words_per_state);
        }
        let Some(occupant) = u32::try_from(node.saturating_add(1)).ok() else {
            return;
        };
        Self::place(&mut self.slots, hash, occupant);
        self.len = self.len.saturating_add(1);
    }

    fn grow(&mut self, arena: &[u64], words_per_state: usize) {
        let new_cap = self.slots.len().saturating_mul(2).max(64);
        let mut next = vec![(0_u32, 0_u32); new_cap];
        for &(_, occupant) in &self.slots {
            if occupant == 0 {
                continue;
            }
            let Some(node) = usize::try_from(occupant.saturating_sub(1)).ok() else {
                continue;
            };
            let start = node.saturating_mul(words_per_state);
            let stored = arena
                .get(start..start.saturating_add(words_per_state))
                .unwrap_or(&[]);
            Self::place(&mut next, hash_words(stored), occupant);
        }
        self.slots = next;
    }

    fn place(slots: &mut [(u32, u32)], hash: u64, occupant: u32) {
        let mask = slots.len().saturating_sub(1);
        let tag = Self::tag(hash);
        let mut idx = Self::slot_index(hash, mask);
        for _ in 0..slots.len() {
            let Some(slot) = slots.get_mut(idx) else {
                return;
            };
            if slot.1 == 0 {
                *slot = (tag, occupant);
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
}

struct Successor {
    step: usize,
    violation: Option<Property>,
    words_start: usize,
    hash: u64,
    existing: Option<usize>,
}

struct Search<'c, 'm, 'memo> {
    compiled: &'c Compiled<'m>,
    initial: McState,
    config: McConfig,
    por: bool,
    safety_before_stuck: bool,
    first_stuck: Option<(usize, ViolationKind, Property)>,
    depth_truncated: bool,
    graph: Graph,
    index: StateIndex,
    memo: &'memo mut MemoState,
    scratch_current: Vec<u64>,
    scratch_next: Vec<u64>,
    scratch_write_codes: Vec<Option<u64>>,
    scratch_succ_words: Vec<u64>,
    scratch_successors: Vec<Successor>,
}

#[cfg(test)]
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

impl Search<'_, '_, '_> {
    fn track_enabled(&self) -> bool {
        self.config.fairness != FairnessMode::None
    }

    fn fire_step(&mut self, step: usize) -> Result<Option<Successor>, StepError> {
        let refused = |fault| StepError::Refused(step, fault);
        if !self
            .compiled
            .packed
            .enabled(step, &self.scratch_current, self.memo)
            .map_err(refused)?
        {
            return Ok(None);
        }
        self.compiled
            .packed
            .fire(
                step,
                &self.scratch_current,
                &mut self.scratch_next,
                &mut self.scratch_write_codes,
                self.memo,
            )
            .map_err(refused)?;
        let affected = self
            .compiled
            .laws_by_step
            .get(step)
            .map_or(&[][..], Vec::as_slice);
        let mut violation = self.compiled.packed.law_violation_subset(
            affected
                .iter()
                .copied()
                .filter(|&i| !self.compiled.constraint_laws.has(i)),
            &self.scratch_next,
            self.memo,
        );
        if violation.is_none() && !self.compiled.constraint_laws.is_empty() {
            violation = self.compiled.packed.law_violation_subset(
                affected
                    .iter()
                    .copied()
                    .filter(|&i| self.compiled.constraint_laws.has(i)),
                &self.scratch_next,
                self.memo,
            );
            if matches!(violation, Some(Property::Law { .. })) {
                return Ok(None);
            }
        }
        let hash = hash_words(&self.scratch_next);
        let existing = self.index.get(
            &self.graph.arena,
            self.graph.words_per_state,
            &self.scratch_next,
            hash,
        );
        let words_start = self.scratch_succ_words.len();
        self.scratch_succ_words
            .extend_from_slice(&self.scratch_next);
        Ok(Some(Successor {
            step,
            violation,
            words_start,
            hash,
            existing,
        }))
    }

    fn collect_all_successors(&mut self) -> Result<usize, StepError> {
        self.scratch_successors.clear();
        self.scratch_succ_words.clear();
        for step in 0..self.compiled.steps.len() {
            if let Some(succ) = self.fire_step(step)? {
                self.scratch_successors.push(succ);
            }
        }
        Ok(0)
    }

    fn collect_por_successors(&mut self) -> Result<usize, StepError> {
        self.scratch_successors.clear();
        self.scratch_succ_words.clear();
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
                if let Some(succ) = self.fire_step(step)? {
                    if succ.violation.is_some() {
                        self.scratch_successors.push(succ);
                        return Ok(0);
                    }
                    if succ.existing.is_some() || self.compiled.visible.has(step) {
                        reducible = false;
                    }
                    self.scratch_successors.push(succ);
                }
            }
            if self.scratch_successors.len() > start_idx && reducible {
                return Ok(start_idx);
            }
        }
        Ok(0)
    }

    fn record_stuck_or_finish(
        &mut self,
        node: usize,
        depth: usize,
        start_idx: usize,
    ) -> Result<Option<Explored>, McError> {
        if start_idx >= self.scratch_successors.len()
            && let Some((kind, property)) = self.compiled.packed.stuck(&self.scratch_current)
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
            for succ in self.scratch_successors.get(start_idx..).unwrap_or(&[]) {
                enabled.insert(succ.step);
            }
        }
        if depth >= self.config.max_depth {
            let has_more = start_idx < self.scratch_successors.len();
            if !has_more {
                self.graph.mark_expanded(node);
            }
            self.scratch_successors.clear();
            return Ok(has_more.then_some(Explored::Done { complete: false }));
        }
        Ok(None)
    }

    fn check_horizon_cutoff(&mut self, node: usize) -> Result<Option<Explored>, McError> {
        let mut any_enabled = false;
        for step in 0..self.compiled.steps.len() {
            if self
                .compiled
                .packed
                .enabled(step, &self.scratch_current, self.memo)
                .unwrap_or(true)
            {
                any_enabled = true;
                if let Some(enabled) = self.graph.enabled.get_mut(node) {
                    enabled.insert(step);
                } else {
                    break;
                }
            }
        }
        if !any_enabled {
            self.graph.mark_expanded(node);
            if let Some((kind, property)) = self.compiled.packed.stuck(&self.scratch_current) {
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
        }
        Ok(any_enabled.then_some(Explored::Done { complete: false }))
    }

    fn expand(&mut self, node: usize) -> Result<Option<Explored>, McError> {
        self.scratch_current.copy_from_slice(self.graph.words(node));
        let depth = self.graph.depth(node);
        if depth >= self.config.max_depth {
            return self.check_horizon_cutoff(node);
        }
        let use_lazy_por = self.por && depth < self.config.max_depth;
        let collected = if use_lazy_por {
            self.collect_por_successors()
        } else {
            self.collect_all_successors()
        };
        let start_idx = match collected {
            Ok(start) => start,
            Err(StepError::Refused(step, fault)) => {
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
        };
        if let Some(done) = self.record_stuck_or_finish(node, depth, start_idx)? {
            return Ok(Some(done));
        }
        if depth >= self.config.max_depth {
            return Ok(None);
        }
        let track_enabled = self.track_enabled();
        let wps = self.graph.words_per_state;
        let succ_count = self.scratch_successors.len();
        for idx in start_idx..succ_count {
            let Some(succ) = self.scratch_successors.get_mut(idx) else {
                continue;
            };
            let step = succ.step;
            let words_start = succ.words_start;
            let hash = succ.hash;
            let existing = succ.existing;
            let violation = succ.violation.take();
            let words = self
                .scratch_succ_words
                .get(words_start..words_start.saturating_add(wps))
                .unwrap_or(&[]);
            let target = if let Some(target) =
                existing.or_else(|| self.index.get(&self.graph.arena, wps, words, hash))
            {
                target
            } else {
                let limit = self.config.max_states.min(MAX_INDEXED_STATES);
                let Some(slot) = reserve_state(self.graph.len(), limit) else {
                    return Ok(Some(Explored::Budget));
                };
                let hop = Hop {
                    from: node,
                    step,
                    to: slot,
                };
                self.graph
                    .push(words, Some(hop), depth.saturating_add(1), track_enabled);
                self.index.insert(&self.graph.arena, wps, hash, hop.to);
                if let Some(property) = violation {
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
            self.graph.push_edge(node, step, target);
        }
        self.graph.mark_expanded(node);
        Ok(None)
    }

    fn run(&mut self) -> Result<Explored, McError> {
        let limit = self.config.max_states.min(MAX_INDEXED_STATES);
        let Some(root) = reserve_state(self.graph.len(), limit) else {
            return Ok(Explored::Budget);
        };
        let words = self.compiled.layout.encode(&self.initial)?;
        let law = law_violation(&self.compiled.laws, &self.initial);
        let track_enabled = self.track_enabled();
        let wps = self.graph.words_per_state;
        self.graph.push(&words, None, 0, track_enabled);
        self.index
            .insert(&self.graph.arena, wps, hash_words(&words), root);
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

pub(crate) fn run_compiled_with_memo(
    compiled: &Compiled<'_>,
    initial: McState,
    config: &McConfig,
    safety_before_stuck: bool,
    memo: &mut MemoState,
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
        memo,
        scratch_current: vec![0_u64; words_per_state],
        scratch_next: vec![0_u64; words_per_state],
        scratch_write_codes: Vec::new(),
        scratch_succ_words: Vec::new(),
        scratch_successors: Vec::new(),
    };
    let explored = search.run()?;
    let graph = search.graph;
    let initial = search.initial;
    let max_depth_reached = graph
        .depth
        .iter()
        .copied()
        .max()
        .and_then(|d| usize::try_from(d).ok())
        .unwrap_or_default();
    let stats = McStats {
        states_explored: graph.len(),
        edges_explored: graph.edge_count,
        max_depth_reached,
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

fn run_compiled(
    compiled: &Compiled<'_>,
    initial: McState,
    config: &McConfig,
    safety_before_stuck: bool,
) -> Result<McReport, McError> {
    let mut memo = MemoState::for_pool(&compiled.packed.pool);
    run_compiled_with_memo(compiled, initial, config, safety_before_stuck, &mut memo)
}

pub fn check(model: &McModel, config: &McConfig) -> Result<McReport, McError> {
    let compiled = Compiled::new(model)?;
    let initial = compiled.initial.clone();
    run_compiled(&compiled, initial, config, false)
}

#[cfg(test)]
mod generated;
