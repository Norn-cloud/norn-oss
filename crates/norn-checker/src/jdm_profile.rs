//! Minimal compatibility surface for retired v1 JDM decision-graph helpers.

use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, ArtifactKind};

/// Maximum nesting depth of sub-decision calls.
pub const MAX_SUB_DECISION_DEPTH: usize = 3;
/// Maximum sub-decision closure size.
pub const MAX_SUB_DECISION_CLOSURE: usize = 16;

/// Minimal rule lookup pool used by structural adapters.
pub(crate) struct Pool<'a> {
    by_id: BTreeMap<(&'a str, &'a str), &'a ArtifactEnvelope>,
}

impl<'a> Pool<'a> {
    pub(crate) fn new(artifacts: &'a [ArtifactEnvelope], base: &'a [ArtifactEnvelope]) -> Self {
        let mut by_id = BTreeMap::new();
        for artifact in base.iter().chain(artifacts) {
            if artifact.kind() == ArtifactKind::Rule {
                by_id.insert(
                    (artifact.artifact_id.as_str(), artifact.version.as_str()),
                    artifact,
                );
            }
        }
        Self { by_id }
    }

    pub(crate) fn target(
        &self,
        owner: &ArtifactEnvelope,
        key: &str,
    ) -> Option<&'a ArtifactEnvelope> {
        let dep = owner
            .dependencies
            .iter()
            .find(|dep| dep.kind == ArtifactKind::Rule && dep.artifact_id == key)?;
        self.by_id
            .get(&(dep.artifact_id.as_str(), dep.version.as_deref()?))
            .copied()
    }
}

/// Sub-decision closure handle retained for `norn-checker-wasm` ABI compatibility.
#[derive(Debug, Clone)]
pub struct RuleClosure<'a> {
    pub root: &'a ArtifactEnvelope,
    pub sub_decisions: BTreeMap<&'a str, &'a ArtifactEnvelope>,
    pub digest: String,
}

/// Error returned when resolving a legacy rule sub-decision closure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleClosureError {
    Retired { artifact_id: String },
}

impl std::fmt::Display for RuleClosureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Retired { artifact_id } => {
                write!(
                    f,
                    "rule '{artifact_id}': legacy RuleIR v2 sub-decision closures are retired"
                )
            }
        }
    }
}

impl std::error::Error for RuleClosureError {}

/// Legacy `RuleIR` v2 sub-decision closure shim (retired in typed Core v3).
///
/// # Errors
/// Always returns [`RuleClosureError::Retired`].
pub fn rule_closure<'a>(
    _artifacts: &'a [ArtifactEnvelope],
    _base: &'a [ArtifactEnvelope],
    artifact_id: &str,
) -> Result<RuleClosure<'a>, RuleClosureError> {
    Err(RuleClosureError::Retired {
        artifact_id: artifact_id.to_owned(),
    })
}
