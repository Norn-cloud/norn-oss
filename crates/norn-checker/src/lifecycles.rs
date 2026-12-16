#![doc = " Declared lifecycle codes and effective [`Machine`] representation."]

use std::collections::BTreeSet;

use norn_ir::v2::core::CoreProgram;
use norn_ir::{
    ArtifactEnvelope, EntityRoot, Lifecycle, LifecycleOutcome, ObjectTypeName, PropertyType,
    TransitionId, TransitionTrigger,
};

use crate::entity_artifacts::{Decoded, decode_v2};

pub mod codes {
    pub const INVALID_GUARD_DIAGNOSTIC: &str = "lifecycle.validation.invalid_guard_diagnostic";
    pub const PUBLICATION_GUARD: &str = "core.projection.publication_guard";
    pub const PATH_PROPERTY_VIOLATED: &str = "lifecycle.validation.path_property_violated";
    pub const UNKNOWN_PROPERTY: &str = "lifecycle.validation.unknown_property";
    pub const PROPERTY_NOT_ENUM: &str = "lifecycle.validation.property_not_enum";
    pub const PROPERTY_NULLABLE: &str = "lifecycle.validation.property_nullable";
    pub const PROPERTY_COMPUTED: &str = "lifecycle.validation.property_computed";
    pub const DUPLICATE_LIFECYCLE: &str = "lifecycle.validation.duplicate_lifecycle";
    pub const UNKNOWN_STATE: &str = "lifecycle.validation.unknown_state";
    pub const DUPLICATE_STATE: &str = "lifecycle.validation.duplicate_state";
    pub const EMPTY_INITIAL: &str = "lifecycle.validation.empty_initial";
    pub const INVALID_TRANSITION_ID: &str = "lifecycle.validation.invalid_transition_id";
    pub const DUPLICATE_TRANSITION_ID: &str = "lifecycle.validation.duplicate_transition_id";
    pub const EMPTY_TRANSITION_SOURCE: &str = "lifecycle.validation.empty_transition_source";
    pub const SELF_TRANSITION: &str = "lifecycle.validation.self_transition";
    pub const DUPLICATE_TRANSITION: &str = "lifecycle.validation.duplicate_transition";
    pub const TERMINAL_HAS_TRANSITION: &str = "lifecycle.validation.terminal_has_transition";
    pub const UNREACHABLE_STATE: &str = "lifecycle.validation.unreachable_state";
    pub const DEAD_END_STATE: &str = "lifecycle.validation.dead_end_state";
    pub const DEFAULT_NOT_INITIAL: &str = "lifecycle.validation.default_not_initial";
    pub const EMPTY_GUARD: &str = "lifecycle.validation.empty_guard";
    pub const INVALID_GUARD: &str = "lifecycle.validation.invalid_guard";
    pub const DROPS_GUARD: &str = "lifecycle.validation.drops_guard";
    pub const WIDENS_TRANSITION: &str = "lifecycle.validation.widens_transition";
    pub const WIDENS_INITIAL: &str = "lifecycle.validation.widens_initial";
    pub const UNDECLARED_WRITE: &str = "lifecycle.validation.undeclared_write";
}

#[derive(Debug, Clone)]
pub struct Machine<'a> {
    pub states: Vec<&'a str>,
    pub(crate) initial: BTreeSet<&'a str>,
    pub(crate) terminal: BTreeSet<&'a str>,
    pub transitions: Vec<Edge<'a>>,
    pub(crate) endings: Vec<(&'a str, LifecycleOutcome)>,
}

#[derive(Debug, Clone)]
pub struct Edge<'a> {
    pub id: &'a TransitionId,
    pub(crate) from: BTreeSet<&'a str>,
    pub(crate) to: &'a str,
    pub(crate) guards: Vec<&'a CoreProgram>,
    pub(crate) trigger: Option<&'a TransitionTrigger>,
}

impl<'a> Machine<'a> {
    #[must_use]
    pub fn declared(lifecycle: &'a Lifecycle, states: Vec<&'a str>) -> Self {
        let keep: BTreeSet<&str> = states.iter().copied().collect();
        Self {
            initial: lifecycle
                .initial
                .iter()
                .map(String::as_str)
                .filter(|s| keep.contains(s))
                .collect(),
            terminal: lifecycle
                .terminal
                .iter()
                .map(String::as_str)
                .filter(|s| keep.contains(s))
                .collect(),
            endings: lifecycle
                .endings
                .iter()
                .map(|e| (e.state.as_str(), e.outcome))
                .filter(|(s, _)| keep.contains(s))
                .collect(),
            transitions: lifecycle
                .transitions
                .iter()
                .filter(|t| keep.contains(t.to.as_str()))
                .filter_map(|t| {
                    let from: BTreeSet<&str> = t
                        .from
                        .iter()
                        .map(String::as_str)
                        .filter(|s| keep.contains(s))
                        .collect();
                    (!from.is_empty()).then(|| Edge {
                        id: &t.id,
                        from,
                        to: t.to.as_str(),
                        guards: t.guards.iter().collect(),
                        trigger: t.trigger.as_ref(),
                    })
                })
                .collect(),
            states,
        }
    }
}

#[doc = " One lifecycle declaration extracted from an `EntityIR` v2 object type."]
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredLifecycle {
    pub artifact_id: String,
    pub object_type: ObjectTypeName,
    pub states: Vec<String>,
    pub lifecycle: Lifecycle,
}

#[doc = " Extract declared lifecycles from `EntityIR` v2 object types in `artifacts`."]
#[must_use]
pub fn declared_lifecycles(artifacts: &[ArtifactEnvelope]) -> Vec<DeclaredLifecycle> {
    let mut out = Vec::new();
    for artifact in artifacts {
        let Decoded::Root(root) = decode_v2(artifact) else {
            continue;
        };
        let EntityRoot::V2(root) = *root else {
            continue;
        };
        for lifecycle in root.object_type.lifecycles {
            let states = root
                .object_type
                .properties
                .iter()
                .find(|prop| prop.id == lifecycle.property)
                .and_then(|prop| {
                    if let PropertyType::Enum { values } = &prop.property_type {
                        Some(values.iter().map(|v| v.value.clone()).collect())
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            out.push(DeclaredLifecycle {
                artifact_id: artifact.artifact_id.clone(),
                object_type: root.object_type.name.clone(),
                states,
                lifecycle,
            });
        }
    }
    out
}
