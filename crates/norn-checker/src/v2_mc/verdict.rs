#![doc = " Exploring a grounded model and judging its counterexamples."]

use std::collections::BTreeSet;

use norn_ir::ConsumptionMode;
use norn_ir::v2::claims::{BindingMode, ClaimRef, ResourceBinding};
use norn_mc::{
    ClaimFault, ClaimStatus, CounterexampleTrace, FieldValue, Instance, McOutcome, McState,
    PreparedModel, Property, StepLabel, ViolationKind,
};

use super::{Act, CONFIG, Domain, Finding, Grounded, Kind, claim, has, show, step_act};
use crate::v2_ext::SLOT;
use crate::v2_ext::codes::{MC_CLAIM_FAULT, MC_DEADLOCK, MC_LAW_VIOLATION, MC_STRANDED_LINEAR};

impl Domain {
    #[doc = " The first reportable counterexample from any explored initial state,"]
    #[doc = " compiling the grounded model once and checking safety before stuck states"]
    #[doc = " in a single BFS pass per initial state."]
    pub(super) fn explore(&self, grounded: &Grounded) -> Option<(Finding, CounterexampleTrace)> {
        let initials = self.initial_states(grounded);
        let extra_objects = initials.iter().flat_map(|state| state.keys());
        let prepared = PreparedModel::with_universe(&grounded.model, extra_objects).ok()?;
        for initial in initials {
            let Some(trace) = counterexample(&prepared, &initial) else {
                continue;
            };
            let found = match trace.kind {
                ViolationKind::Safety => self.safety(grounded, &trace),
                ViolationKind::Deadlock | ViolationKind::Liveness => self.stuck(grounded, &trace),
            };
            if let Some(found) = found {
                return Some((found, trace));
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

    #[doc = " Report a live linear object, or else an unsettled one, that the stuck"]
    #[doc = " state at the end of `trace` leaves where no step can ever move it."]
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
            let resting = resting(kind, instance);
            if kind.consumption == ConsumptionMode::Linear {
                linear.get_or_insert((object, kind));
            } else if let Some(at) = resting.filter(|at| {
                kind.lifecycle
                    .as_ref()
                    .is_some_and(|lifecycle| !has(&lifecycle.terminal, at))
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

    #[doc = " Whether no step of the domain can ever consume `object` or settle it"]
    #[doc = " from `state`."]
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

    #[doc = " Whether some binding of `binders` may consume `object`, or move its"]
    #[doc = " lifecycle to a terminal state, ignoring every guard."]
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
                && !reach.is_disjoint(&lifecycle.terminal))
    }
}

#[doc = " A replayed counterexample of `prepared` from `initial` that passes through no timer."]
fn counterexample(
    prepared: &PreparedModel<'_>,
    initial: &std::collections::BTreeMap<
        ClaimRef,
        std::collections::BTreeMap<norn_ir::PropertyId, FieldValue>,
    >,
) -> Option<CounterexampleTrace> {
    let report = prepared.check_initial(initial, &CONFIG, true).ok()?;
    let McOutcome::Violation(trace) = report.outcome else {
        return None;
    };
    let timed = trace
        .steps
        .iter()
        .any(|step| !matches!(step.label, StepLabel::Action { .. }));
    (!timed && prepared.replay_trace(&trace).is_ok()).then_some(*trace)
}

#[doc = " The lifecycle state `instance` rests in."]
fn resting(kind: &Kind, instance: &Instance) -> Option<String> {
    let lifecycle = kind.lifecycle.as_ref()?;
    match instance.fields.get(&lifecycle.property) {
        Some(FieldValue::Enum(at)) => Some(at.clone()),
        Some(FieldValue::Bool(_) | FieldValue::Int(_)) | None => None,
    }
}

#[doc = " `trace` as its initial state, then each step with the objects it changes."]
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

#[doc = " Every object of `state`, or only those that differ from `before`."]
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
