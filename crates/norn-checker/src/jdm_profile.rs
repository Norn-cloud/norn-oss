use std::collections::BTreeMap;

use norn_ir::ArtifactEnvelope;

pub const MAX_SUB_DECISION_DEPTH: usize = 3;
pub const MAX_SUB_DECISION_CLOSURE: usize = 16;

#[derive(Debug, Clone)]
pub struct RuleClosure<'a> {
    pub root: &'a ArtifactEnvelope,
    pub sub_decisions: BTreeMap<&'a str, &'a ArtifactEnvelope>,
    pub digest: String,
}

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

pub fn rule_closure<'a>(
    _artifacts: &'a [ArtifactEnvelope],
    _base: &'a [ArtifactEnvelope],
    artifact_id: &str,
) -> Result<RuleClosure<'a>, RuleClosureError> {
    Err(RuleClosureError::Retired {
        artifact_id: artifact_id.to_owned(),
    })
}
