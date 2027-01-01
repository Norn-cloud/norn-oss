use std::collections::BTreeSet;

use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
use norn_ir::{PropertyId, TransitionId};
use serde::{Deserialize, Serialize};

use crate::explore::{Compiled, Graph, Hop};
use crate::model::{McError, McModel};
use crate::state::McState;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum StepLabel {
    Action {
        name: String,
    },
    Tick {
        object: ClaimRef,
    },
    Timer {
        object: ClaimRef,
        transition: TransitionId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClaimFault {
    DoubleConsume,
    ConsumePinned,
    Resurrection,
    AlreadyProduced,
    Missing,
    UseAfterConsume,
    ReleaseUnpinned,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Property {
    Law {
        name: String,
    },
    Claim {
        fault: ClaimFault,
        claim: ClaimRef,
    },
    Domain {
        object: ClaimRef,
        property: PropertyId,
    },
    Eval {
        detail: String,
    },
    DeadlockFreedom,
    Discharge {
        claim: ClaimRef,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViolationKind {
    Safety,
    Deadlock,
    Liveness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TraceStep {
    pub label: StepLabel,
    pub claim_delta: ClaimDelta,
    pub released: BTreeSet<ClaimRef>,
    pub after: Option<McState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CounterexampleTrace {
    pub kind: ViolationKind,
    pub violated_property: Property,
    pub initial: McState,
    pub steps: Vec<TraceStep>,
    pub lasso_start: Option<usize>,
}

pub(crate) fn hops_trace(
    compiled: &Compiled<'_>,
    initial: &McState,
    graph: &Graph,
    hops: &[Hop],
    kind: ViolationKind,
    violated_property: Property,
) -> Result<CounterexampleTrace, McError> {
    let steps = hops
        .iter()
        .map(|hop| {
            let after = compiled.layout.decode(graph.words(hop.to))?;
            Ok(compiled.trace_step(hop.step, Some(after)))
        })
        .collect::<Result<Vec<_>, McError>>()?;
    Ok(CounterexampleTrace {
        kind,
        violated_property,
        initial: initial.clone(),
        steps,
        lasso_start: None,
    })
}

pub(crate) fn replay_compiled(
    compiled: &Compiled<'_>,
    trace: &CounterexampleTrace,
    require_model_initial: bool,
) -> Result<(), McError> {
    let diverged = |at: usize| McError::Invalid(format!("replay diverged at step {at}"));
    if require_model_initial && trace.initial != compiled.initial {
        return Err(diverged(0));
    }
    compiled.layout.encode(&trace.initial)?;
    let mut before = vec![trace.initial.clone()];
    let mut state = trace.initial.clone();
    for (at, step) in trace.steps.iter().enumerate() {
        let id = compiled.step_id(&step.label).ok_or_else(|| diverged(at))?;
        let outcome = match compiled.enabled(&state, id) {
            Ok(true) => {
                let result = compiled.fire(&state, id);
                if let Ok(next) = &result {
                    compiled.layout.encode(next)?;
                }
                result
            }
            Ok(false) => return Err(diverged(at)),
            Err(fault) => Err(fault),
        };
        let last = at.saturating_add(1) == trace.steps.len();
        match (outcome, &step.after) {
            (Ok(next), Some(after)) if &next == after => state = next,
            (Err(fault), None) if last && fault == trace.violated_property => {}
            _ => return Err(diverged(at)),
        }
        before.push(state.clone());
    }
    let last_refused = trace.steps.last().is_some_and(|step| step.after.is_none());
    if !last_refused && trace.kind == ViolationKind::Safety {
        let confirmed = match &trace.violated_property {
            Property::Law { .. } => {
                crate::state::law_violation(&compiled.laws, &state).as_ref()
                    == Some(&trace.violated_property)
            }
            Property::DeadlockFreedom => {
                !(0..compiled.steps.len()).any(|id| compiled.enabled(&state, id).unwrap_or(true))
            }
            Property::Claim { .. } | Property::Discharge { .. } => true,
            Property::Domain { .. } | Property::Eval { .. } => false,
        };
        if !confirmed {
            return Err(McError::Invalid(
                "replay did not reproduce the claimed safety violation".into(),
            ));
        }
    }
    match trace.lasso_start {
        Some(start) if before.get(start) != Some(&state) => Err(diverged(start)),
        Some(_) | None => Ok(()),
    }
}

pub fn replay(model: &McModel, trace: &CounterexampleTrace) -> Result<(), McError> {
    let compiled = Compiled::new(model)?;
    replay_compiled(&compiled, trace, true)
}
