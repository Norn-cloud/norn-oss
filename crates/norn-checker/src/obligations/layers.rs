use std::collections::BTreeSet;

use norn_ir::PropertyTypeName;
use serde_json::Value;
use sha2::Digest as _;

use crate::TenantLayer;

use super::{Challenge, ChallengeError, DefinitionSource, SummarySource, translation};

pub fn build_summary_challenge_for_context<'a>(
    source: impl Into<SummarySource<'a>>,
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
    semantics: &Value,
    assumptions: &Value,
    assurance: &Value,
) -> Result<Challenge, ChallengeError> {
    let body = source.into().build_body(
        registry,
        tenant,
        semantics.clone(),
        assumptions.clone(),
        assurance.clone(),
    )?;
    let bytes = norn_canonical::canonical_json_exact_of(&body)
        .map_err(|_err| ChallengeError::LossyInput)?;
    Ok(Challenge {
        body,
        sha256: format!("sha256:{:x}", sha2::Sha256::digest(bytes)),
    })
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "public compatibility signature"
)]
pub fn translation_for_context(
    _source: &DefinitionSource,
    _registry: &BTreeSet<PropertyTypeName>,
    _tenant: Option<TenantLayer<'_>>,
    _semantics: Value,
    _assumptions: Value,
    _assurance: Value,
) -> Result<translation::Batch, ChallengeError> {
    Err(ChallengeError::Closure)
}
