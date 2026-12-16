#![doc = " Minimal compatibility surface for retired v1 JDM decision-graph helpers."]

use std::collections::BTreeMap;

use norn_ir::ArtifactEnvelope;

#[doc = " Maximum nesting depth of sub-decision calls."]
pub const MAX_SUB_DECISION_DEPTH: usize = 3;
#[doc = " Maximum sub-decision closure size."]
pub const MAX_SUB_DECISION_CLOSURE: usize = 16;

#[doc = " Sub-decision closure handle retained for `norn-checker-wasm` ABI compatibility."]
#[derive(Debug, Clone)]
pub struct RuleClosure<'a> {
    pub root: &'a ArtifactEnvelope,
    pub sub_decisions: BTreeMap<&'a str, &'a ArtifactEnvelope>,
    pub digest: String,
}

#[doc = " Error returned when resolving a legacy rule sub-decision closure."]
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

#[doc = " Legacy `RuleIR` v2 sub-decision closure shim (retired in typed Core v3)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Always returns [`RuleClosureError::Retired`]."]
pub fn rule_closure<'a>(
    _artifacts: &'a [ArtifactEnvelope],
    _base: &'a [ArtifactEnvelope],
    artifact_id: &str,
) -> Result<RuleClosure<'a>, RuleClosureError> {
    Err(RuleClosureError::Retired {
        artifact_id: artifact_id.to_owned(),
    })
}
