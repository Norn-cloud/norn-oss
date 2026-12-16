#![doc = " Deterministic counterexample traces and their replay."]

use std::collections::BTreeSet;

use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
use norn_ir::{PropertyId, TransitionId};
use serde::{Deserialize, Serialize};

use crate::explore::{Compiled, Graph, Hop};
use crate::model::{McError, McModel};
use crate::state::McState;

#[doc = " One ground step: an action, a clock tick of one object, or a timer"]
#[doc = " transition of one object."]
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

#[doc = " How a claim delta breaks the claim discipline."]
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

#[doc = " The property a counterexample violates."]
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

#[doc = " Safety (a bad state or step), deadlock, or liveness (an obligation left"]
#[doc = " undischarged on a stuck state or a fair lasso)."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViolationKind {
    Safety,
    Deadlock,
    Liveness,
}

#[doc = " One replayable step: its label, the claim delta it commits, the claims it"]
#[doc = " releases, and the state after it (`None` for a refused step)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TraceStep {
    pub label: StepLabel,
    pub claim_delta: ClaimDelta,
    pub released: BTreeSet<ClaimRef>,
    pub after: Option<McState>,
}

#[doc = " A shortest path to the violation; a lasso repeats"]
#[doc = " `steps[lasso_start..]` forever."]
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
) -> CounterexampleTrace {
    CounterexampleTrace {
        kind,
        violated_property,
        initial: initial.clone(),
        steps: hops
            .iter()
            .map(|hop| {
                let after = compiled.layout.decode(graph.words(hop.to));
                compiled.trace_step(hop.step, Some(after))
            })
            .collect(),
        lasso_start: None,
    }
}

#[doc = " Re-fire every step of `trace` through an already-compiled model's semantics."]
pub(crate) fn replay_compiled(
    compiled: &Compiled<'_>,
    trace: &CounterexampleTrace,
    require_model_initial: bool,
) -> Result<(), McError> {
    let diverged = |at: usize| McError::Invalid(format!("replay diverged at step {at}"));
    if require_model_initial && trace.initial != compiled.initial {
        return Err(diverged(0));
    }
    let mut before = vec![trace.initial.clone()];
    let mut state = trace.initial.clone();
    for (at, step) in trace.steps.iter().enumerate() {
        let id = compiled.step_id(&step.label).ok_or_else(|| diverged(at))?;
        let outcome = match compiled.enabled(&state, id) {
            Ok(true) => compiled.fire(&state, id),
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
    match trace.lasso_start {
        Some(start) if before.get(start) != Some(&state) => Err(diverged(start)),
        Some(_) | None => Ok(()),
    }
}

#[doc = " Re-fire every step of `trace` through the model's semantics."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`McError::Invalid`] naming the first step whose label, enabledness,"]
#[doc = " state or refusal differs, or a lasso that does not close."]
pub fn replay(model: &McModel, trace: &CounterexampleTrace) -> Result<(), McError> {
    let compiled = Compiled::new(model)?;
    replay_compiled(&compiled, trace, true)
}
