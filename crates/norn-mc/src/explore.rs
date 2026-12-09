//! Breadth-first explicit-state exploration under explicit bounds.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ConsumptionMode;
use norn_ir::v2::claims::{ClaimDelta, ClaimRef};

use crate::liveness;
use crate::model::{
    ActionModel, FairnessMode, McConfig, McError, McModel, TransitionModel, binding, holds,
};
use crate::por;
use crate::state::{
    McState, action_enabled, fire_action, fire_tick, fire_timer, fresh, law_violation, settled,
    tick_enabled, timer_enabled, undischarged,
};
use crate::trace::{
    CounterexampleTrace, Property, StepLabel, TraceStep, ViolationKind, hops_trace,
};

/// One ground step of the compiled model.
#[derive(Debug, Clone)]
pub(crate) enum Step<'m> {
    Action(&'m ActionModel),
    Tick(ClaimRef),
    Timer(ClaimRef, &'m TransitionModel),
}

/// A model with its ground steps, their independence components and
/// visibility, its linear claims and its initial state.
#[derive(Debug)]
pub(crate) struct Compiled<'m> {
    pub(crate) model: &'m McModel,
    pub(crate) steps: Vec<Step<'m>>,
    pub(crate) components: Vec<usize>,
    pub(crate) visible: Vec<bool>,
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
        let mut steps: Vec<Step<'m>> = model.actions.iter().map(Step::Action).collect();
        for object in &universe {
            let timers: Vec<&TransitionModel> =
                model
                    .lifecycle_of(object)
                    .map_or_else(Vec::new, |lifecycle| {
                        lifecycle
                            .transitions
                            .iter()
                            .filter(|transition| transition.timer_ticks.is_some())
                            .collect()
                    });
            if !timers.is_empty() {
                steps.push(Step::Tick(object.clone()));
                steps.extend(
                    timers
                        .into_iter()
                        .map(|timer| Step::Timer(object.clone(), timer)),
                );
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
        let laws: Vec<_> = model.laws.iter().map(por::law_locs).collect();
        let visible = frames
            .iter()
            .map(|frame| !frame.claims.is_disjoint(&linear))
            .collect();
        Ok(Self {
            model,
            components: por::components(&frames, &laws),
            steps,
            visible,
            linear,
            initial,
        })
    }

    pub(crate) fn label(&self, step: usize) -> Option<StepLabel> {
        Some(match self.steps.get(step)? {
            Step::Action(action) => StepLabel::Action {
                name: action.name.clone(),
            },
            Step::Tick(object) => StepLabel::Tick {
                object: object.clone(),
            },
            Step::Timer(object, transition) => StepLabel::Timer {
                object: object.clone(),
                transition: transition.id.clone(),
            },
        })
    }

    pub(crate) fn step_id(&self, label: &StepLabel) -> Option<usize> {
        (0..self.steps.len()).find(|step| self.label(*step).as_ref() == Some(label))
    }

    pub(crate) fn enabled(&self, state: &McState, step: usize) -> Result<bool, Property> {
        match self.steps.get(step) {
            Some(Step::Action(action)) => action_enabled(self.model, action, state),
            Some(Step::Tick(object)) => Ok(tick_enabled(self.model, state, object)),
            Some(Step::Timer(object, transition)) => {
                Ok(timer_enabled(self.model, state, object, transition))
            }
            None => Ok(false),
        }
    }

    pub(crate) fn fire(&self, state: &McState, step: usize) -> Result<McState, Property> {
        match self.steps.get(step) {
            Some(Step::Action(action)) => fire_action(self.model, action, state),
            Some(Step::Tick(object)) => Ok(fire_tick(state, object)),
            Some(Step::Timer(object, transition)) => {
                Ok(fire_timer(self.model, state, object, transition))
            }
            None => Ok(state.clone()),
        }
    }

    pub(crate) fn trace_step(&self, step: usize, after: Option<McState>) -> TraceStep {
        let mut claim_delta = ClaimDelta::default();
        let mut released = BTreeSet::new();
        let label = self.label(step).unwrap_or_else(|| StepLabel::Action {
            name: String::new(),
        });
        if let Some(Step::Action(action)) = self.steps.get(step) {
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
/// explored edges, and every enabled step of each expanded state.
#[derive(Debug, Default)]
pub(crate) struct Graph {
    states: Vec<McState>,
    parent: Vec<Option<Hop>>,
    depth: Vec<usize>,
    edges: Vec<Vec<(usize, usize)>>,
    enabled: Vec<BTreeSet<usize>>,
}

impl Graph {
    fn push(&mut self, state: McState, parent: Option<Hop>, depth: usize) -> usize {
        let node = self.states.len();
        self.states.push(state);
        self.parent.push(parent);
        self.depth.push(depth);
        self.edges.push(Vec::new());
        self.enabled.push(BTreeSet::new());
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

    pub(crate) fn enabled(&self, node: usize) -> Option<&BTreeSet<usize>> {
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

struct Search<'c, 'm> {
    compiled: &'c Compiled<'m>,
    config: McConfig,
    por: bool,
    graph: Graph,
    index: BTreeMap<McState, usize>,
}

impl Search<'_, '_> {
    fn violation(
        &self,
        node: usize,
        refused: Option<usize>,
        kind: ViolationKind,
        property: Property,
    ) -> Explored {
        let mut trace = hops_trace(
            self.compiled,
            &self.graph,
            &self.graph.path_to(node),
            kind,
            property,
        );
        if let Some(step) = refused {
            trace.steps.push(self.compiled.trace_step(step, None));
        }
        Explored::Violation(Box::new(trace))
    }

    fn successors(&self, state: &McState) -> Result<Vec<(usize, McState)>, (usize, Property)> {
        let mut successors = Vec::new();
        for step in 0..self.compiled.steps.len() {
            let enabled = self
                .compiled
                .enabled(state, step)
                .map_err(|fault| (step, fault))?;
            if enabled {
                let next = self
                    .compiled
                    .fire(state, step)
                    .map_err(|fault| (step, fault))?;
                successors.push((step, next));
            }
        }
        Ok(successors)
    }

    fn stuck(&self, state: &McState) -> Option<(ViolationKind, Property)> {
        if let Some(claim) = self
            .compiled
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
        (!settled(self.compiled.model, state))
            .then_some((ViolationKind::Deadlock, Property::DeadlockFreedom))
    }

    fn ample(&self, successors: Vec<(usize, McState)>) -> Vec<(usize, McState)> {
        if !self.por {
            return successors;
        }
        let candidates: Vec<(usize, bool)> = successors
            .iter()
            .map(|(step, next)| (*step, !self.index.contains_key(next)))
            .collect();
        match por::ample(
            &self.compiled.components,
            &self.compiled.visible,
            &candidates,
        ) {
            Some(picked) => successors
                .into_iter()
                .enumerate()
                .filter(|(position, _)| holds(&picked, position))
                .map(|(_, successor)| successor)
                .collect(),
            None => successors,
        }
    }

    fn expand(&mut self, node: usize) -> Option<Explored> {
        let state = self.graph.state(node)?.clone();
        let successors = match self.successors(&state) {
            Ok(successors) => successors,
            Err((step, fault)) => {
                return Some(self.violation(node, Some(step), ViolationKind::Safety, fault));
            }
        };
        if successors.is_empty()
            && let Some((kind, property)) = self.stuck(&state)
        {
            return Some(self.violation(node, None, kind, property));
        }
        if let Some(enabled) = self.graph.enabled.get_mut(node) {
            enabled.extend(successors.iter().map(|(step, _)| *step));
        }
        let depth = self.graph.depth(node);
        if depth >= self.config.max_depth {
            return (!successors.is_empty()).then_some(Explored::Done { complete: false });
        }
        for (step, next) in self.ample(successors) {
            let target = if let Some(&target) = self.index.get(&next) {
                target
            } else {
                if self.graph.len() >= self.config.max_states {
                    return Some(Explored::Budget);
                }
                let hop = Hop {
                    from: node,
                    step,
                    to: self.graph.len(),
                };
                let law = law_violation(self.compiled.model, &next);
                self.index.insert(next.clone(), hop.to);
                self.graph.push(next, Some(hop), depth.saturating_add(1));
                if let Some(property) = law {
                    return Some(self.violation(hop.to, None, ViolationKind::Safety, property));
                }
                hop.to
            };
            if let Some(edges) = self.graph.edges.get_mut(node) {
                edges.push((step, target));
            }
        }
        None
    }

    fn run(&mut self) -> Explored {
        if self.config.max_states == 0 {
            return Explored::Budget;
        }
        let initial = self.compiled.initial.clone();
        self.index.insert(initial.clone(), 0);
        let law = law_violation(self.compiled.model, &initial);
        self.graph.push(initial, None, 0);
        if let Some(property) = law {
            return self.violation(0, None, ViolationKind::Safety, property);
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
        index: BTreeMap::new(),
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
