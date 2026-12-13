//! Bounded model checking of the v2 domain a pool declares, through
//! `norn-mc`.
//!
//! The v2 objects, actions and single-object laws are lowered to an
//! [`McModel`] that is exact where it is defined and silent elsewhere:
//!
//! - a property is modelled when it is a bool, an enum, an int of at most
//!   [`MAX_INT_VALUES`] values, or the one lifecycle property; decimals,
//!   dates, text and links are not;
//! - an action is modelled only when every precondition and write is a
//!   parameter-free program over modelled properties of its own bindings,
//!   its lifecycle write is a constant some declared transition reaches, and
//!   every object it produces gets each modelled property any program reads.
//!   Any other action is left out, so the model under-approximates the
//!   domain;
//! - a law is modelled when it reads only modelled properties of its trigger
//!   object, and holds of every object of that type while it exists;
//! - the objects actions bind exist from the start, in an initial lifecycle
//!   state with any modelled values the laws admit; each grounding produces
//!   one fresh object; pins keep a claim live and consumes end it, and the
//!   claim store refuses a missing, already produced, or (without a
//!   lifecycle) consumed object.
//!
//! Every counterexample is replayed through `norn-mc` before it is reported;
//! one through a timer is not. A law or claim violation reached by modelled
//! steps is a real run. A stuck state is reported only for an object no step
//! of the whole domain can ever move: none can consume it or change its
//! lifecycle state from where it rests, or every action binding its type is
//! modelled and binds nothing else. `BoundedExhausted` and `BudgetExceeded`
//! verdicts report nothing.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ClaimRef, ResourceBinding};
use norn_ir::v2::core::ReadPath;
use norn_ir::{
    ArtifactEnvelope, ConsumptionMode, DiagnosticSeverity, ObjectTypeName, PropertyId, TransitionId,
};
use norn_mc::{FairnessMode, FieldDomain, LifecycleModel, McConfig, McModel, McProgram, StepLabel};
use serde_json::Value;

use crate::v2_ext::{EXT, at, laws};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, RemediationHint, Span};
use lower::{act, covers, kind, law, read_fields};

mod ground;
mod lower;
mod verdict;

/// The exploration bound of one run: small enough for every `norn check`.
const CONFIG: McConfig = McConfig {
    max_depth: 12,
    max_states: 2048,
    enable_por: true,
    fairness: FairnessMode::None,
};
/// The most values a modelled int property may take.
const MAX_INT_VALUES: u64 = 16;
/// The most ground actions one model may hold.
const MAX_STEPS: usize = 256;
/// The most initial states explored.
const MAX_INITIAL: usize = 16;
/// Timer transitions round to whole minutes; a trace through one is never
/// reported.
const MILLIS_PER_TICK: u64 = 60_000;
/// The always-enabled step that stands for nobody acting, so that only
/// safety ends a run.
const IDLE: &str = "idle";

/// One v2 object type.
struct Kind {
    artifact: String,
    consumption: ConsumptionMode,
    lifecycle: Option<LifecycleModel>,
    fields: BTreeMap<PropertyId, FieldDomain>,
}

/// One v2 action.
struct Act {
    artifact: String,
    id: String,
    bindings: Vec<ResourceBinding>,
    /// The constant lifecycle target each slot is written, or `None` for a
    /// lifecycle write that is not a constant.
    moves: BTreeMap<String, Option<String>>,
    exact: Option<Exact>,
}

/// The modelled part of an action.
#[derive(Default)]
struct Exact {
    refusals: Vec<McProgram>,
    writes: Vec<(ReadPath, McProgram)>,
    /// The slot its lifecycle write moves and each transition that may.
    transition: Option<(String, Vec<TransitionId>)>,
}

/// One modelled single-object law.
struct Law {
    artifact: String,
    pointer: String,
    id: String,
    object_type: ObjectTypeName,
    alias: String,
    program: McProgram,
}

/// The modelled declarations of a pool.
struct Domain {
    kinds: BTreeMap<ObjectTypeName, Kind>,
    acts: Vec<Act>,
    laws: Vec<Law>,
}

/// A grounded model and where its names came from.
struct Grounded {
    model: McModel,
    steps: BTreeMap<String, usize>,
    laws: BTreeMap<String, (usize, ClaimRef)>,
    /// Objects every modelled action was grounded over.
    complete: BTreeSet<ClaimRef>,
    seeds: Vec<ClaimRef>,
}

/// One reportable counterexample.
struct Finding {
    code: &'static str,
    artifact: String,
    pointer: String,
    message: String,
}

/// Model-check the v2 domain `pool` declares and report a counterexample
/// that involves one of the `candidates` artifacts.
pub(crate) fn check(
    pool: &[(&ArtifactEnvelope, Value)],
    candidates: &BTreeSet<&str>,
) -> Option<Diagnostic> {
    let domain = Domain::new(pool);
    let grounded = domain.ground()?;
    let (finding, trace) = domain.explore(&grounded)?;
    let involved = trace.steps.iter().any(|step| {
        step_act(&grounded, &step.label)
            .and_then(|index| domain.acts.get(index))
            .is_some_and(|act| candidates.contains(act.artifact.as_str()))
    });
    if !involved && !candidates.contains(finding.artifact.as_str()) {
        return None;
    }
    let severity = crate::codes::lookup(finding.code)
        .map_or(DiagnosticSeverity::Error, |entry| entry.severity.clone());
    Some(Diagnostic {
        code: DiagnosticCode::new(finding.code),
        severity,
        message: finding.message,
        span: Some(Span::pointer(finding.pointer)),
        artifact_id: Some(finding.artifact),
        remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness: None,
    })
}

impl Domain {
    fn new(pool: &[(&ArtifactEnvelope, Value)]) -> Self {
        let mut kinds = BTreeMap::new();
        let mut actions = BTreeMap::new();
        let mut rules = Vec::new();
        for (artifact, payload) in pool {
            let ext = at(payload, EXT);
            let id = artifact.artifact_id.as_str();
            if let Some(object) = ext.get("object")
                && let Some(name) = at(object, "/name").as_str()
            {
                kinds.insert(ObjectTypeName(name.to_owned()), kind(id, object, payload));
            } else if let Some((name, object)) =
                crate::v2_ext::law_flow::entity_object_shape(payload)
            {
                kinds.insert(ObjectTypeName(name), kind(id, &object, payload));
            }
            if let Some(action) = ext.get("action")
                && let Some(name) = at(action, "/contract/actionId").as_str()
            {
                actions.insert(name.to_owned(), (id, action));
            }
            rules.extend(
                laws(payload)
                    .into_iter()
                    .map(|(pointer, rule)| (id, pointer, rule)),
            );
        }
        let laws: Vec<Law> = rules
            .iter()
            .filter_map(|(id, pointer, rule)| law(&kinds, id, pointer, rule))
            .collect();
        let mut acts: Vec<Act> = actions
            .into_iter()
            .map(|(name, (id, action))| act(&kinds, id, name, action))
            .collect();
        let read = read_fields(&kinds, &acts, &laws);
        for act in &mut acts {
            if !covers(&kinds, act, &read) {
                act.exact = None;
            }
        }
        Self { kinds, acts, laws }
    }

    fn kind_of(&self, object_type: &ObjectTypeName) -> Option<&Kind> {
        self.kinds.get(object_type)
    }
}

fn step_act(grounded: &Grounded, label: &StepLabel) -> Option<usize> {
    match label {
        StepLabel::Action { name } => grounded.steps.get(name).copied(),
        StepLabel::Tick { .. } | StepLabel::Timer { .. } => None,
    }
}

fn claim(object_type: &ObjectTypeName, object_id: String) -> ClaimRef {
    ClaimRef {
        object_type: object_type.clone(),
        object_id,
    }
}

/// Set membership: a logarithmic lookup.
fn has<T: Ord + ?Sized, Q: Ord + std::borrow::Borrow<T>>(set: &BTreeSet<Q>, item: &T) -> bool {
    set.contains(item)
}

fn show(object: &ClaimRef) -> String {
    format!("{}{}", object.object_type.0, object.object_id)
}
