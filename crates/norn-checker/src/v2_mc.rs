use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ClaimRef, ResourceBinding};
use norn_ir::v2::core::ReadPath;
use norn_ir::{
    ArtifactEnvelope, ConsumptionMode, DiagnosticSeverity, ObjectTypeName, PropertyId, TransitionId,
};
use norn_mc::{FairnessMode, FieldDomain, LifecycleModel, McConfig, McModel, McProgram, StepLabel};
use serde_json::Value;

use crate::v2_ext::{EXT, at, laws};
use crate::{
    BoundedIncomplete, Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticWitness,
    RemediationHint, Span,
};
use lower::{KernelMeta, act, covers, kind, law, read_fields};

mod ground;
mod lower;
mod slice;
#[cfg(test)]
mod tests;
mod verdict;
use slice::{Influence, Slice};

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
    kernel_fields: BTreeSet<PropertyId>,
    opaque_kernel: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkipReason {
    Input,
    Setting,
    LinkedRead,
    UnsupportedField,
    UnsupportedRuleShape,
}

impl SkipReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Setting => "setting",
            Self::LinkedRead => "linked_read",
            Self::UnsupportedField => "unsupported_field",
            Self::UnsupportedRuleShape => "unsupported_rule_shape",
        }
    }
}

struct Act {
    artifact: String,
    id: String,
    bindings: Vec<ResourceBinding>,
    owned_children: Vec<ObjectTypeName>,
    moves: BTreeMap<String, Option<String>>,
    exact: Option<Exact>,
    skip: Option<SkipReason>,
}

impl Act {
    fn touched_types(&self) -> impl Iterator<Item = &ObjectTypeName> {
        self.bindings
            .iter()
            .map(|binding| &binding.object_type)
            .chain(&self.owned_children)
    }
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

struct SkippedLaw {
    artifact: String,
    pointer: String,
    id: String,
    object_type: Option<ObjectTypeName>,
    reason: SkipReason,
}

struct Domain {
    kinds: BTreeMap<ObjectTypeName, Kind>,
    acts: Vec<Act>,
    laws: Vec<Law>,
    skipped_laws: Vec<SkippedLaw>,
    kernel_affects: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
    malformed_kernel_artifacts: Vec<String>,
}

struct Grounded {
    model: McModel,
    steps: BTreeMap<String, usize>,
    targets: BTreeMap<String, (usize, ClaimRef)>,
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
) -> Vec<Diagnostic> {
    let mut domain = Domain::new(pool);
    let mut diagnostics = Vec::new();
    let graph = Influence::new(&domain);
    for (index, law) in domain.laws.iter().enumerate() {
        let slice = graph.slice(&domain, index, law);
        domain.check_slice(&slice, candidates, &mut diagnostics);
    }
    let lifecycle = domain.lifecycle_slice();
    domain.check_slice(&lifecycle, candidates, &mut diagnostics);
    domain.report_skips(candidates, &mut diagnostics);
    diagnostics
}

impl Domain {
    fn check_slice(&self, slice: &Slice, candidates: &BTreeSet<&str>, out: &mut Vec<Diagnostic>) {
        if slice.actions.is_empty() {
            return;
        }
        let law = slice.law.and_then(|index| self.laws.get(index));
        let target = law
            .map(|law| (law.artifact.as_str(), law.pointer.as_str()))
            .filter(|(artifact, _)| candidates.contains(*artifact))
            .or_else(|| {
                slice
                    .acts(self)
                    .find(|act| candidates.contains(act.artifact.as_str()))
                    .map(|act| (act.artifact.as_str(), "/payload"))
            })
            .or_else(|| {
                slice
                    .acts(self)
                    .flat_map(|act| &act.bindings)
                    .filter_map(|binding| self.kind_of(&binding.object_type))
                    .find(|kind| candidates.contains(kind.artifact.as_str()))
                    .map(|kind| (kind.artifact.as_str(), "/payload"))
            });
        let Some((artifact, pointer)) = target else {
            return;
        };
        let mut warn = |mut bound: BoundedIncomplete| {
            bound.law_id = law.map(|law| law.id.clone());
            let subject = law.map_or("lifecycle and claims", |law| law.id.as_str());
            let reason = match bound.maximum {
                Some(maximum) => format!("{} limit {maximum}", bound.reason),
                None => bound.reason.to_owned(),
            };
            out.push(Diagnostic {
                code: DiagnosticCode::new("verification.analysis.advisory"),
                severity: DiagnosticSeverity::Warning,
                message: format!("{subject}: BoundedIncomplete ({reason}, {} grounded steps, {} states, {} edges, depth {})",
                    bound.grounded_steps, bound.states_explored,
                    bound.edges_explored, bound.max_depth_reached),
                span: Some(Span::pointer(pointer)),
                artifact_id: Some(artifact.to_owned()),
                remediation: RemediationHint::None,
                witness: Some(DiagnosticWitness {
                    steps: Vec::new(), counterexample: None, bounded: Some(bound),
                }),
            });
        };
        let grounded = match self.ground(slice) {
            Ok(grounded) => grounded,
            Err(grounded_steps) => {
                warn(BoundedIncomplete {
                    law_id: None,
                    reason: "steps",
                    maximum: Some(MAX_STEPS),
                    grounded_steps,
                    states_explored: 0,
                    edges_explored: 0,
                    max_depth_reached: 0,
                    initial_index: None,
                });
                return;
            }
        };
        let Some((finding, trace)) = self.explore(&grounded, law.is_some(), &mut warn) else {
            return;
        };
        let involved = trace.steps.iter().any(|step| {
            step_act(&grounded, &step.label)
                .and_then(|index| self.acts.get(index))
                .is_some_and(|act| candidates.contains(act.artifact.as_str()))
        });
        if involved || candidates.contains(finding.artifact.as_str()) {
            let severity =
                crate::codes::severity_of(finding.code).unwrap_or(DiagnosticSeverity::Error);
            out.push(Diagnostic {
                code: DiagnosticCode::new(finding.code),
                severity,
                message: finding.message,
                span: Some(Span::pointer(finding.pointer)),
                artifact_id: Some(finding.artifact),
                remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
                witness: None,
            });
        }
    }
}

impl Domain {
    fn new(pool: &[(&ArtifactEnvelope, Value)]) -> Self {
        let kernel = KernelMeta::from_pool(pool);
        let has_malformed_kernel = kernel.has_malformed_kernel();
        let mut kinds = BTreeMap::new();
        let mut actions = BTreeMap::new();
        let mut rules = Vec::new();
        for (artifact, payload) in pool {
            let ext = at(payload, EXT);
            let id = artifact.artifact_id.as_str();
            if let Some(object) = ext.get("object")
                && let Some(name) = at(object, "/name").as_str()
            {
                let ty = ObjectTypeName(name.to_owned());
                let parsed = kind(
                    id,
                    object,
                    payload,
                    kernel.fields_of(&ty),
                    kernel.is_opaque(&ty) || has_malformed_kernel,
                );
                kinds.insert(ty, parsed);
            } else if let Some((name, object)) =
                crate::v2_ext::law_flow::entity_object_shape(payload)
            {
                let ty = ObjectTypeName(name);
                let parsed = kind(
                    id,
                    &object,
                    payload,
                    kernel.fields_of(&ty),
                    kernel.is_opaque(&ty) || has_malformed_kernel,
                );
                kinds.insert(ty, parsed);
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
        let mut laws = Vec::new();
        let mut skipped_laws = Vec::new();
        for (id, pointer, rule) in &rules {
            match law(&kinds, has_malformed_kernel, id, pointer, rule) {
                Ok(admitted) => laws.push(admitted),
                Err(skipped) => skipped_laws.push(skipped),
            }
        }
        let acts: Vec<Act> = actions
            .into_iter()
            .map(|(name, (id, action))| act(&kinds, &kernel, id, name, action))
            .collect();
        let (kernel_affects, malformed_kernel_artifacts) = kernel.into_parts();
        Self {
            kinds,
            acts,
            laws,
            skipped_laws,
            kernel_affects,
            malformed_kernel_artifacts,
        }
    }

    fn has_malformed_kernel(&self) -> bool {
        !self.malformed_kernel_artifacts.is_empty()
    }

    fn act_affects(&self, act: &Act, ty: &ObjectTypeName) -> bool {
        self.has_malformed_kernel()
            || act.touched_types().any(|touched| {
                touched == ty
                    || self
                        .kernel_affects
                        .get(touched)
                        .is_some_and(|targets| targets.contains(ty))
            })
    }

    fn skipped_action_target<'a>(
        &'a self,
        act: &'a Act,
        candidates: &BTreeSet<&str>,
    ) -> Option<&'a str> {
        if candidates.contains(act.artifact.as_str()) {
            return Some(act.artifact.as_str());
        }
        self.laws
            .iter()
            .find(|law| {
                candidates.contains(law.artifact.as_str())
                    && self.act_affects(act, &law.object_type)
            })
            .map(|law| law.artifact.as_str())
            .or_else(|| {
                self.skipped_laws
                    .iter()
                    .find(|law| {
                        candidates.contains(law.artifact.as_str())
                            && law
                                .object_type
                                .as_ref()
                                .is_some_and(|ty| self.act_affects(act, ty))
                    })
                    .map(|law| law.artifact.as_str())
            })
            .or_else(|| {
                act.touched_types()
                    .flat_map(|touched| {
                        std::iter::once(touched)
                            .chain(self.kernel_affects.get(touched).into_iter().flatten())
                    })
                    .filter_map(|ty| self.kind_of(ty))
                    .find(|kind| candidates.contains(kind.artifact.as_str()))
                    .map(|kind| kind.artifact.as_str())
            })
            .or_else(|| {
                self.malformed_kernel_artifacts
                    .iter()
                    .find(|id| candidates.contains(id.as_str()))
                    .map(String::as_str)
            })
    }

    fn has_dynamics(&self, ty: &ObjectTypeName) -> bool {
        self.acts.iter().any(|act| self.act_affects(act, ty))
            || self
                .kind_of(ty)
                .and_then(|kind| kind.lifecycle.as_ref())
                .is_some_and(|lc| lc.transitions.iter().any(|t| t.timer_ticks.is_some()))
    }

    fn report_skips(&self, candidates: &BTreeSet<&str>, out: &mut Vec<Diagnostic>) {
        let mut governed_types: BTreeSet<&ObjectTypeName> = self
            .laws
            .iter()
            .map(|law| &law.object_type)
            .chain(
                self.skipped_laws
                    .iter()
                    .filter_map(|law| law.object_type.as_ref()),
            )
            .chain(self.kinds.iter().filter_map(|(name, kind)| {
                (kind.lifecycle.is_some() || kind.consumption == ConsumptionMode::Linear)
                    .then_some(name)
            }))
            .collect();
        for law in &self.skipped_laws {
            if !candidates.contains(law.artifact.as_str()) {
                continue;
            }
            let active = law
                .object_type
                .as_ref()
                .map_or(!self.acts.is_empty(), |ty| self.has_dynamics(ty));
            if !active {
                continue;
            }
            if let Some(ty) = &law.object_type {
                governed_types.insert(ty);
            }
            let reason = law.reason.as_str();
            out.push(Diagnostic {
                code: DiagnosticCode::new("verification.analysis.advisory"),
                severity: DiagnosticSeverity::Warning,
                message: format!(
                    "{}: BoundedIncomplete ({reason}, law skipped from bounded model check)",
                    law.id
                ),
                span: Some(Span::pointer(&law.pointer)),
                artifact_id: Some(law.artifact.clone()),
                remediation: RemediationHint::None,
                witness: Some(DiagnosticWitness {
                    steps: Vec::new(),
                    counterexample: None,
                    bounded: Some(BoundedIncomplete {
                        law_id: Some(law.id.clone()),
                        reason,
                        maximum: None,
                        grounded_steps: 0,
                        states_explored: 0,
                        edges_explored: 0,
                        max_depth_reached: 0,
                        initial_index: None,
                    }),
                }),
            });
        }
        for act in &self.acts {
            let Some(skip) = act.skip else {
                continue;
            };
            let touches_governed = (self.has_malformed_kernel()
                && (!governed_types.is_empty() || !self.skipped_laws.is_empty()))
                || act.touched_types().any(|touched| {
                    governed_types.contains(touched)
                        || self.kernel_affects.get(touched).is_some_and(|targets| {
                            targets.iter().any(|t| governed_types.contains(t))
                        })
                });
            if !touches_governed {
                continue;
            }
            let Some(artifact_id) = self.skipped_action_target(act, candidates) else {
                continue;
            };
            let reason = skip.as_str();
            out.push(Diagnostic {
                code: DiagnosticCode::new("verification.analysis.advisory"),
                severity: DiagnosticSeverity::Warning,
                message: format!(
                    "{}: BoundedIncomplete ({reason}, action skipped from bounded model check)",
                    act.id
                ),
                span: Some(Span::pointer("/payload")),
                artifact_id: Some(artifact_id.to_owned()),
                remediation: RemediationHint::None,
                witness: Some(DiagnosticWitness {
                    steps: Vec::new(),
                    counterexample: None,
                    bounded: Some(BoundedIncomplete {
                        law_id: None,
                        reason,
                        maximum: None,
                        grounded_steps: 0,
                        states_explored: 0,
                        edges_explored: 0,
                        max_depth_reached: 0,
                        initial_index: None,
                    }),
                }),
            });
        }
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
