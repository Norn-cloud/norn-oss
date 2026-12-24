use std::collections::BTreeSet;

use norn_ir::ConsumptionMode;
use norn_ir::v2::claims::{BindingMode, ClaimRef, ResourceBinding};
use norn_mc::{
    ClaimFault, ClaimStatus, CounterexampleTrace, FieldValue, Instance, McOutcome, McState,
    PreparedModel, Property, StepLabel, ViolationKind,
};

use super::{
    Act, BoundedIncomplete, CONFIG, Domain, Finding, Grounded, Kind, MAX_INITIAL, claim, has, show,
    step_act,
};
use crate::v2_ext::SLOT;
use crate::v2_ext::codes::{MC_CLAIM_FAULT, MC_DEADLOCK, MC_LAW_VIOLATION, MC_STRANDED_LINEAR};

pub(super) fn validate_trace(
    prepared: &PreparedModel<'_>,
    trace: &CounterexampleTrace,
) -> Result<(), &'static str> {
    if trace
        .steps
        .iter()
        .any(|step| !matches!(step.label, StepLabel::Action { .. }))
    {
        return Err("timerStep");
    }
    prepared.replay_trace(trace).map_err(|_error| "traceReplay")
}

impl Domain {
    pub(super) fn explore(
        &self,
        grounded: &Grounded,
        safety_only: bool,
        warn: &mut dyn FnMut(BoundedIncomplete),
    ) -> Option<(Finding, CounterexampleTrace)> {
        let (initials, truncated) = self.initial_states(grounded);
        let grounded_steps = grounded.model.actions.len();
        let mut incomplete = BoundedIncomplete {
            law_id: None,
            reason: "initialStates",
            maximum: Some(MAX_INITIAL),
            grounded_steps,
            states_explored: 0,
            edges_explored: 0,
            max_depth_reached: 0,
            initial_index: None,
        };
        if truncated {
            warn(incomplete.clone());
        }
        incomplete.maximum = None;
        let extra_objects = initials.iter().flat_map(|state| state.keys());
        let Ok(prepared) = PreparedModel::with_universe(&grounded.model, extra_objects) else {
            warn(BoundedIncomplete {
                reason: "modelPreparation",
                ..incomplete
            });
            return None;
        };
        let prepared = if safety_only {
            prepared
        } else {
            prepared.constrain_successors_to_laws()
        };
        for (index, initial) in initials.into_iter().enumerate() {
            let Ok(report) = prepared.check_initial(&initial, &CONFIG, true) else {
                warn(BoundedIncomplete {
                    reason: "checkInitial",
                    initial_index: Some(index),
                    ..incomplete.clone()
                });
                continue;
            };
            let stats = report.stats;
            let mut exhausted = |reason, maximum| {
                warn(BoundedIncomplete {
                    law_id: None,
                    reason,
                    maximum,
                    grounded_steps,
                    states_explored: stats.states_explored,
                    edges_explored: stats.edges_explored,
                    max_depth_reached: stats.max_depth_reached,
                    initial_index: Some(index),
                });
            };
            if stats.depth_truncated {
                exhausted("depth", Some(CONFIG.max_depth));
            }
            let trace = match report.outcome {
                McOutcome::BudgetExceeded { max_states, .. } => {
                    exhausted("states", Some(max_states));
                    continue;
                }
                McOutcome::BoundedExhausted { .. } | McOutcome::VerifiedBounded { .. } => continue,
                McOutcome::Violation(trace) => trace,
            };
            if trace.steps.is_empty() && matches!(trace.violated_property, Property::Law { .. }) {
                continue;
            }
            if let Err(reason) = validate_trace(&prepared, &trace) {
                exhausted(reason, None);
                continue;
            }
            let found = match trace.kind {
                ViolationKind::Safety
                    if !safety_only || matches!(trace.violated_property, Property::Law { .. }) =>
                {
                    self.safety(grounded, &trace)
                }
                ViolationKind::Deadlock | ViolationKind::Liveness if !safety_only => {
                    self.stuck(grounded, &trace)
                }
                ViolationKind::Safety | ViolationKind::Deadlock | ViolationKind::Liveness => None,
            };
            if let Some(found) = found {
                return Some((found, *trace));
            }
            if safety_only {
                let reason = match trace.violated_property {
                    Property::Claim { .. } => "claimFault",
                    Property::Domain { .. } => "domainFault",
                    Property::Eval { .. } => "evaluationFault",
                    Property::Law { .. } => "unmappedLaw",
                    Property::DeadlockFreedom | Property::Discharge { .. } => continue,
                };
                exhausted(reason, None);
            }
        }
        None
    }

    fn safety(&self, grounded: &Grounded, trace: &CounterexampleTrace) -> Option<Finding> {
        if trace.steps.is_empty() {
            return None;
        }
        let shown = render(trace);
        match &trace.violated_property {
            Property::Law { name } => {
                let (index, object) = grounded.laws.get(name)?;
                let law = self.laws.get(*index)?;
                Some(Finding {
                    code: MC_LAW_VIOLATION,
                    artifact: law.artifact.clone(),
                    pointer: law.pointer.clone(),
                    message: format!(
                        "{}: modelled steps reach a state of {} that violates it, so the commit reaching it is refused; refuse that step with a precondition: {shown}",
                        law.id,
                        show(object)
                    ),
                })
            }
            Property::Claim { fault, claim } => {
                let fault = match fault {
                    ClaimFault::DoubleConsume => "double consume",
                    ClaimFault::UseAfterConsume => "use after consume",
                    ClaimFault::ConsumePinned => "consume of a pinned claim",
                    ClaimFault::Resurrection => "resurrection",
                    ClaimFault::AlreadyProduced
                    | ClaimFault::Missing
                    | ClaimFault::ReleaseUnpinned => return None,
                };
                let act = self
                    .acts
                    .get(step_act(grounded, &trace.steps.last()?.label)?)?;
                Some(Finding {
                    code: MC_CLAIM_FAULT,
                    artifact: act.artifact.clone(),
                    pointer: format!("{SLOT}/action"),
                    message: format!(
                        "{}: its preconditions and lifecycle still admit it on {} after it is consumed ({fault}); move the object to a terminal state when consuming it or refuse the step: {shown}",
                        act.id,
                        show(claim)
                    ),
                })
            }
            Property::Domain { .. }
            | Property::Eval { .. }
            | Property::DeadlockFreedom
            | Property::Discharge { .. } => None,
        }
    }

    fn stuck(&self, grounded: &Grounded, trace: &CounterexampleTrace) -> Option<Finding> {
        if trace.lasso_start.is_some() {
            return None;
        }
        let state = trace
            .steps
            .last()
            .and_then(|step| step.after.as_ref())
            .unwrap_or(&trace.initial);
        let objects = state.objects.iter().flat_map(|(object_type, instances)| {
            instances
                .iter()
                .map(move |(id, instance)| (claim(object_type, id.clone()), instance))
        });
        let mut linear = None;
        let mut unsettled = None;
        for (object, instance) in objects {
            let Some(kind) = self.kind_of(&object.object_type) else {
                continue;
            };
            if instance.claim == ClaimStatus::Consumed || !self.frozen(grounded, &object, state) {
                continue;
            }
            let current = current_state(kind, instance);
            if kind.consumption == ConsumptionMode::Linear {
                linear.get_or_insert((object, kind));
            } else if let Some(at) = current.filter(|at| {
                kind.lifecycle
                    .as_ref()
                    .is_some_and(|lifecycle| !lifecycle.allows_rest(at))
            }) {
                unsettled.get_or_insert((object, kind, at));
            }
        }
        let shown = render(trace);
        if let Some((object, kind)) = linear {
            return Some(Finding {
                code: MC_STRANDED_LINEAR,
                artifact: kind.artifact.clone(),
                pointer: format!("{SLOT}/object"),
                message: format!(
                    "{}: linear {} can be left live with no step that can ever consume it; add an action that consumes it from where it rests: {shown}",
                    object.object_type.0,
                    show(&object)
                ),
            });
        }
        let (object, kind, at) = unsettled?;
        Some(Finding {
            code: MC_DEADLOCK,
            artifact: kind.artifact.clone(),
            pointer: format!("{SLOT}/object"),
            message: format!(
                "{}: {} can be stuck in non-terminal state {at} with no step that can ever move it: {shown}",
                object.object_type.0,
                show(&object)
            ),
        })
    }

    fn frozen(&self, grounded: &Grounded, object: &ClaimRef, state: &McState) -> bool {
        let binders: Vec<(&Act, &ResourceBinding)> = self
            .acts
            .iter()
            .flat_map(|act| act.bindings.iter().map(move |binding| (act, binding)))
            .filter(|(_, binding)| {
                binding.object_type == object.object_type && binding.mode != BindingMode::Produce
            })
            .collect();
        let local = grounded.complete.contains(object)
            && binders
                .iter()
                .all(|(act, _)| act.exact.is_some() && act.bindings.len() == 1);
        local || !self.movable(&binders, object, state)
    }

    fn movable(
        &self,
        binders: &[(&Act, &ResourceBinding)],
        object: &ClaimRef,
        state: &McState,
    ) -> bool {
        let Some(kind) = self.kind_of(&object.object_type) else {
            return true;
        };
        let consumes = |reach: &dyn Fn(&str) -> bool| {
            binders.iter().any(|(act, binding)| {
                binding.mode == BindingMode::Consume
                    && match act.moves.get(&binding.name) {
                        None | Some(None) => true,
                        Some(Some(target)) => kind.lifecycle.as_ref().is_some_and(|lifecycle| {
                            lifecycle.transitions.iter().any(|transition| {
                                &transition.to == target
                                    && transition.from.iter().any(|from| reach(from.as_str()))
                            })
                        }),
                    }
            })
        };
        let Some(lifecycle) = &kind.lifecycle else {
            return consumes(&|_| true);
        };
        let Some(FieldValue::Enum(at)) = state.field(object, &lifecycle.property) else {
            return true;
        };
        let mut targets: BTreeSet<&str> = BTreeSet::new();
        let mut anywhere = false;
        for (act, binding) in binders {
            match act.moves.get(&binding.name) {
                Some(Some(target)) => {
                    targets.insert(target.as_str());
                }
                Some(None) => anywhere = true,
                None => {}
            }
        }
        let mut reach = BTreeSet::from([at.clone()]);
        loop {
            let before = reach.len();
            for transition in &lifecycle.transitions {
                let fired = anywhere
                    || transition.timer_ticks.is_some()
                    || has(&targets, transition.to.as_str());
                if fired && !transition.from.is_disjoint(&reach) {
                    reach.insert(transition.to.clone());
                }
            }
            if reach.len() == before {
                break;
            }
        }
        consumes(&|state: &str| reach.contains(state))
            || (kind.consumption != ConsumptionMode::Linear
                && reach.iter().any(|at| lifecycle.allows_rest(at)))
    }
}

fn current_state(kind: &Kind, instance: &Instance) -> Option<String> {
    let lifecycle = kind.lifecycle.as_ref()?;
    match instance.fields.get(&lifecycle.property) {
        Some(FieldValue::Enum(at)) => Some(at.clone()),
        Some(FieldValue::Bool(_) | FieldValue::Int(_)) | None => None,
    }
}

fn render(trace: &CounterexampleTrace) -> String {
    let mut parts = vec![format!("from {}", describe(&trace.initial, None))];
    let mut before = &trace.initial;
    for (index, step) in trace.steps.iter().enumerate() {
        let label = match &step.label {
            StepLabel::Action { name } => name.clone(),
            StepLabel::Tick { object } => format!("tick of {}", show(object)),
            StepLabel::Timer { object, transition } => {
                format!("timer {} of {}", transition.0, show(object))
            }
        };
        let effect = match &step.after {
            Some(after) => {
                let changed = describe(after, Some(before));
                before = after;
                format!("gives {changed}")
            }
            None => "faults".to_owned(),
        };
        parts.push(format!("{}. {label} {effect}", index.saturating_add(1)));
    }
    parts.join("; ")
}

fn describe(state: &McState, before: Option<&McState>) -> String {
    let mut shown = Vec::new();
    for (object_type, instances) in &state.objects {
        for (id, instance) in instances {
            let object = claim(object_type, id.clone());
            if before.is_some_and(|before| before.instance(&object) == Some(instance)) {
                continue;
            }
            let status = match instance.claim {
                ClaimStatus::Live => "live",
                ClaimStatus::Pinned => "pinned",
                ClaimStatus::Consumed => "consumed",
            };
            let mut fields = vec![status.to_owned()];
            fields.extend(instance.fields.iter().map(|(property, value)| {
                let value = match value {
                    FieldValue::Bool(flag) => flag.to_string(),
                    FieldValue::Int(number) => number.to_string(),
                    FieldValue::Enum(text) => text.clone(),
                };
                format!("{}={value}", property.0)
            }));
            shown.push(format!("{} [{}]", show(&object), fields.join(", ")));
        }
    }
    if shown.is_empty() {
        "no change".to_owned()
    } else {
        shown.join(", ")
    }
}
