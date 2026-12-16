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

const CONFIG: McConfig = McConfig {
    max_depth: 12,
    max_states: 2048,
    enable_por: true,
    fairness: FairnessMode::None,
};
const MAX_INT_VALUES: u64 = 16;
const MAX_STEPS: usize = 256;
const MAX_INITIAL: usize = 16;
const MILLIS_PER_TICK: u64 = 60_000;

struct Kind {
    artifact: String,
    consumption: ConsumptionMode,
    lifecycle: Option<LifecycleModel>,
    fields: BTreeMap<PropertyId, FieldDomain>,
}

struct Act {
    artifact: String,
    id: String,
    bindings: Vec<ResourceBinding>,
    moves: BTreeMap<String, Option<String>>,
    exact: Option<Exact>,
}

#[derive(Default)]
struct Exact {
    refusals: Vec<McProgram>,
    writes: Vec<(ReadPath, McProgram)>,
    transition: Option<(String, Vec<TransitionId>)>,
}

struct Law {
    artifact: String,
    pointer: String,
    id: String,
    object_type: ObjectTypeName,
    alias: String,
    program: McProgram,
}

struct Domain {
    kinds: BTreeMap<ObjectTypeName, Kind>,
    acts: Vec<Act>,
    laws: Vec<Law>,
}

struct Grounded {
    model: McModel,
    steps: BTreeMap<String, usize>,
    laws: BTreeMap<String, (usize, ClaimRef)>,
    complete: BTreeSet<ClaimRef>,
    seeds: Vec<ClaimRef>,
}

struct Finding {
    code: &'static str,
    artifact: String,
    pointer: String,
    message: String,
}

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
    let severity = crate::codes::severity_of(finding.code).unwrap_or(DiagnosticSeverity::Error);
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

fn has<T: Ord + ?Sized, Q: Ord + std::borrow::Borrow<T>>(set: &BTreeSet<Q>, item: &T) -> bool {
    set.contains(item)
}

fn show(object: &ClaimRef) -> String {
    format!("{}{}", object.object_type.0, object.object_id)
}
