use crate::authz::CommitBinding;
use crate::read_token_check::{
    CompletenessKind, ReadRequirementKind, ReadSemanticsKind, validate_read_token,
};
use norn_ir::cell_id::CellId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalFrontier {
    pub cell: CellId,
    pub world: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefinitionPin {
    pub version: u64,
    pub model_hash: String,
    pub admission_receipt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthorityPin {
    pub action_id: String,
    pub resource_kind: String,
    pub resource_id: String,
    pub artifact_version: Option<String>,
    pub policy_id: String,
    pub policy_version: String,
    pub resource_version: String,
    pub authorization_epoch: String,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadContext {
    pub frontier: LocalFrontier,
    pub definition_pin: DefinitionPin,
    pub authority_pin: AuthorityPin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadSemantics {
    Exact,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadRequirement {
    Exact,
    AllowStale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadFormat {
    #[serde(rename = "norn.cell.read/v1")]
    V1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadToken {
    pub format: ReadFormat,
    pub context: ReadContext,
    pub completeness: Completeness,
    pub semantics: ReadSemantics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("read token context or exactness requirement does not match")]
pub struct ReadTokenMismatch;

impl ReadToken {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadEnvelope<T> {
    pub token: ReadToken,
    pub value: T,
}

#[cfg(all(test, not(verus_keep_ghost)))]
mod tests {
    use crate::read_token_check::{
        CompletenessKind, ContextMatch, ReadRequirementKind, ReadSemanticsKind, SnapshotFidelity,
        accepts, validate_read_token,
    };

    #[test]
    fn read_token_validation_matches_exact_and_any_laws() {
        let mut checked = 0_usize;
        for context_matches in [false, true] {
            for semantics in [ReadSemanticsKind::Exact, ReadSemanticsKind::Stale] {
                for completeness in [CompletenessKind::Complete, CompletenessKind::Partial] {
                    for requirement in [ReadRequirementKind::Any, ReadRequirementKind::Exact] {
                        let expected = context_matches
                            && match requirement {
                                ReadRequirementKind::Any => true,
                                ReadRequirementKind::Exact => {
                                    matches!(semantics, ReadSemanticsKind::Exact)
                                        && matches!(completeness, CompletenessKind::Complete)
                                }
                            };
                        assert_eq!(
                            validate_read_token(
                                context_matches,
                                semantics,
                                completeness,
                                requirement,
                            ),
                            expected,
                            "{context_matches} {semantics:?} {completeness:?} {requirement:?}"
                        );
                        checked = checked.saturating_add(1_usize);
                    }
                }
            }
        }
        assert_eq!(checked, 16_usize);
        for context in [ContextMatch::Matched, ContextMatch::Mismatch] {
            for fidelity in [SnapshotFidelity::ExactComplete, SnapshotFidelity::Degraded] {
                for requirement in [ReadRequirementKind::Any, ReadRequirementKind::Exact] {
                    let expected = matches!(context, ContextMatch::Matched)
                        && (matches!(requirement, ReadRequirementKind::Any)
                            || matches!(fidelity, SnapshotFidelity::ExactComplete));
                    assert_eq!(
                        accepts(context, fidelity, requirement),
                        expected,
                        "{context:?} {fidelity:?} {requirement:?}"
                    );
                }
            }
        }
    }
}
