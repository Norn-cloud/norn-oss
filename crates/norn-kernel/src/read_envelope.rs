#![doc = " READ-LOCAL-1: a frontier belongs to one cell/world and one pinned context."]
#![doc = " Tokens describe read evidence; they are not authorization grants or global snapshots."]

use crate::authz::CommitBinding;
use crate::read_token_check::{
    CompletenessKind, ReadRequirementKind, ReadSemanticsKind, validate_read_token,
};
use norn_ir::cell_id::CellId;
use serde::{Deserialize, Serialize};

#[doc = " One cell's local frontier, never a network snapshot vector."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalFrontier {
    #[doc = " Durable logical cell identity."]
    pub cell: CellId,
    #[doc = " Bound execution world."]
    pub world: String,
    #[doc = " Revision in this cell's commit order."]
    pub revision: u64,
}

#[doc = " Retained definitions used to interpret the answer."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefinitionPin {
    #[doc = " Local installed-definition generation, zero for the initial model."]
    pub version: u64,
    #[doc = " Semantic model digest."]
    pub model_hash: String,
    #[doc = " Checker admission receipt, when installed definitions retain one."]
    pub admission_receipt: Option<String>,
}

#[doc = " Existing [`CommitBinding`] pins, copied without creating another authority model."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthorityPin {
    #[doc = " Authorized action."]
    pub action_id: String,
    #[doc = " Resource type."]
    pub resource_kind: String,
    #[doc = " Resource identity."]
    pub resource_id: String,
    #[doc = " Resource artifact version."]
    pub artifact_version: Option<String>,
    #[doc = " Policy identity."]
    pub policy_id: String,
    #[doc = " Policy generation."]
    pub policy_version: String,
    #[doc = " Resource generation."]
    pub resource_version: String,
    #[doc = " Existing authorization epoch."]
    pub authorization_epoch: String,
    #[doc = " Policy evaluation time."]
    pub evaluated_at_logical_time: String,
}

impl From<&CommitBinding> for AuthorityPin {
    fn from(binding: &CommitBinding) -> Self {
        Self {
            action_id: binding.action_id.clone(),
            resource_kind: binding.resource_kind.clone(),
            resource_id: binding.resource_id.clone(),
            artifact_version: binding.artifact_version.clone(),
            policy_id: binding.policy_id.clone(),
            policy_version: binding.policy_version.clone(),
            resource_version: binding.resource_version.clone(),
            authorization_epoch: binding.authorization_epoch.clone(),
            evaluated_at_logical_time: binding.evaluated_at_logical_time.clone(),
        }
    }
}

#[doc = " Whole context compared when reusing an answer or token."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadContext {
    #[doc = " Single-entry local frontier."]
    pub frontier: LocalFrontier,
    #[doc = " Exact interpretation pins."]
    pub definition_pin: DefinitionPin,
    #[doc = " Existing policy/resource/epoch binding."]
    pub authority_pin: AuthorityPin,
}

#[doc = " Whether the declared local question was fully answered."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    #[doc = " Complete for this local question and authorized projection."]
    Complete,
    #[doc = " Some requested local coverage is missing."]
    Partial,
}

#[doc = " Freshness relative to the declared local context."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadSemantics {
    #[doc = " Exact at the envelope's local frontier."]
    Exact,
    #[doc = " Retained answer at its stated frontier; no currentness claim."]
    Stale,
}

#[doc = " Consumer's required semantics."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadRequirement {
    #[doc = " Require complete, exact local evidence."]
    Exact,
    #[doc = " Permit explicitly stale or partial evidence at its stated context."]
    AllowStale,
}

#[doc = " Explicit read-envelope version."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadFormat {
    #[doc = " First single-cell read envelope."]
    #[serde(rename = "norn.cell.read/v1")]
    V1,
}

#[doc = " Descriptive read token; possession grants no access."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadToken {
    #[doc = " Wire contract version."]
    pub format: ReadFormat,
    #[doc = " Whole local context, also retained for stale answers."]
    pub context: ReadContext,
    #[doc = " Coverage of the declared question."]
    pub completeness: Completeness,
    #[doc = " Exact versus explicitly stale semantics."]
    pub semantics: ReadSemantics,
}

#[doc = " The token cannot satisfy the requested context or semantics."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("read token context or exactness requirement does not match")]
pub struct ReadTokenMismatch;

impl ReadToken {
    #[doc = " Compare every context pin against trusted expected server context."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Any context mismatch, or stale/incomplete evidence where exact is required."]
    pub fn validate(
        &self,
        expected: &ReadContext,
        requirement: ReadRequirement,
    ) -> Result<(), ReadTokenMismatch> {
        let semantics = match self.semantics {
            ReadSemantics::Exact => ReadSemanticsKind::Exact,
            ReadSemantics::Stale => ReadSemanticsKind::Stale,
        };
        let completeness = match self.completeness {
            Completeness::Complete => CompletenessKind::Complete,
            Completeness::Partial => CompletenessKind::Partial,
        };
        let requirement = match requirement {
            ReadRequirement::AllowStale => ReadRequirementKind::Any,
            ReadRequirement::Exact => ReadRequirementKind::Exact,
        };
        if validate_read_token(
            self.context == *expected,
            semantics,
            completeness,
            requirement,
        ) {
            Ok(())
        } else {
            Err(ReadTokenMismatch)
        }
    }
}

#[doc = " A result with one explicitly local frontier and its interpretation/authority pins."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadEnvelope<T> {
    #[doc = " Versioned local evidence and semantics."]
    pub token: ReadToken,
    #[doc = " Authorized answer to the declared local question."]
    pub value: T,
}
