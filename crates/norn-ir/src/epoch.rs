use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::logical_effect::{
    DOMAIN_EPOCH_HEADER, DOMAIN_EPOCH_TRANSITION, DOMAIN_MIGRATION, DOMAIN_SPLIT_FORWARD,
    LogicalStateError, canonical_commitment_hex, check_epoch_format, check_no_forbidden_keys,
    check_utc_timestamp, check_v2_format, required_nullable,
};
use crate::qualified_ref::{CellId, NormalizedFactRef, QualifiedFactRef};
use crate::runtime::Member;
use crate::{ObjectTypeName, PropertyId, RuntimeValue, UtcTimestamp};

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordSignature {
    pub algorithm: String,
    pub key_id: String,
    pub signature_hex: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AuditUnavailableReason {
    MissingArchivedEvaluator,
    EvaluatorDigestMismatch,
    UnsupportedAbiVersion,
    UnsupportedCodecVersion,
    EvaluatorExecutionFailed,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AuditStatus {
    Verified {
        checked_commits: u64,
        evaluator_sha256: String,
    },
    Unavailable {
        reason: AuditUnavailableReason,
        evaluator_sha256: String,
    },
    Mismatch {
        commit_seq: u64,
        expected_effect_digest: String,
        observed_effect_digest: String,
    },
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluatorArtifactPin {
    pub evaluator_sha256: String,
    pub abi_version: String,
    pub codec_version: String,
    pub tzdb_version: String,
    pub model_hash: String,
    pub policy_hash: String,
}

impl EvaluatorArtifactPin {
    pub fn require_archived_digest(
        &self,
        archived_sha256: Option<&str>,
    ) -> Result<(), AuditStatus> {
        match archived_sha256 {
            None => Err(AuditStatus::Unavailable {
                reason: AuditUnavailableReason::MissingArchivedEvaluator,
                evaluator_sha256: self.evaluator_sha256.clone(),
            }),
            Some(digest) if digest != self.evaluator_sha256 => Err(AuditStatus::Unavailable {
                reason: AuditUnavailableReason::EvaluatorDigestMismatch,
                evaluator_sha256: self.evaluator_sha256.clone(),
            }),
            Some(_) => Ok(()),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EpochHeaderPreimage {
    pub epoch: u64,
    pub format: String,
    pub cell_id: CellId,
    #[serde(deserialize_with = "required_nullable")]
    pub prev_epoch_chain_root: Option<String>,
    pub evaluator_pin: EvaluatorArtifactPin,
    pub opened_at_utc: UtcTimestamp,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EpochHeader {
    pub epoch: u64,
    pub format: String,
    pub cell_id: CellId,
    #[serde(deserialize_with = "required_nullable")]
    pub prev_epoch_chain_root: Option<String>,
    pub genesis_hash: String,
    pub evaluator_pin: EvaluatorArtifactPin,
    pub opened_at_utc: UtcTimestamp,
}

impl EpochHeader {
    #[must_use]
    pub fn preimage(&self) -> EpochHeaderPreimage {
        EpochHeaderPreimage {
            epoch: self.epoch,
            format: self.format.clone(),
            cell_id: self.cell_id.clone(),
            prev_epoch_chain_root: self.prev_epoch_chain_root.clone(),
            evaluator_pin: self.evaluator_pin.clone(),
            opened_at_utc: self.opened_at_utc.clone(),
        }
    }

    pub fn expected_genesis_hash(&self) -> Result<String, LogicalStateError> {
        check_epoch_format(&self.format)?;
        check_utc_timestamp(self.opened_at_utc.as_str())?;
        let preimage = self.preimage();
        canonical_commitment_hex(DOMAIN_EPOCH_HEADER, &preimage)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EpochTransitionPreimage {
    pub format: String,
    pub cell_id: CellId,
    pub from_epoch: u64,
    pub to_epoch: u64,
    pub old_format: String,
    pub new_format: String,
    pub old_chain_root: String,
    pub new_epoch_genesis: String,
    pub logical_state_root: String,
    #[serde(deserialize_with = "required_nullable")]
    pub checkpoint_state_root: Option<String>,
    pub new_evaluator_pin: EvaluatorArtifactPin,
    pub transitioned_at_utc: UtcTimestamp,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EpochTransitionRecord {
    pub format: String,
    pub cell_id: CellId,
    pub from_epoch: u64,
    pub to_epoch: u64,
    pub old_format: String,
    pub new_format: String,
    pub old_chain_root: String,
    pub new_epoch_genesis: String,
    pub logical_state_root: String,
    #[serde(deserialize_with = "required_nullable")]
    pub checkpoint_state_root: Option<String>,
    pub new_evaluator_pin: EvaluatorArtifactPin,
    pub transitioned_at_utc: UtcTimestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<RecordSignature>,
}

impl EpochTransitionRecord {
    #[must_use]
    pub fn preimage(&self) -> EpochTransitionPreimage {
        EpochTransitionPreimage {
            format: self.format.clone(),
            cell_id: self.cell_id.clone(),
            from_epoch: self.from_epoch,
            to_epoch: self.to_epoch,
            old_format: self.old_format.clone(),
            new_format: self.new_format.clone(),
            old_chain_root: self.old_chain_root.clone(),
            new_epoch_genesis: self.new_epoch_genesis.clone(),
            logical_state_root: self.logical_state_root.clone(),
            checkpoint_state_root: self.checkpoint_state_root.clone(),
            new_evaluator_pin: self.new_evaluator_pin.clone(),
            transitioned_at_utc: self.transitioned_at_utc.clone(),
        }
    }

    pub fn commitment_hex(&self) -> Result<String, LogicalStateError> {
        check_v2_format(&self.format)?;
        check_epoch_format(&self.old_format)?;
        check_v2_format(&self.new_format)?;
        check_utc_timestamp(self.transitioned_at_utc.as_str())?;
        let preimage = self.preimage();
        canonical_commitment_hex(DOMAIN_EPOCH_TRANSITION, &preimage)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, JsonSchema)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SemanticChangeOp {
    AddField {
        object_type: ObjectTypeName,
        property_id: PropertyId,
        property_type: String,
        default_value: Option<RuntimeValue>,
    },
    RenameField {
        object_type: ObjectTypeName,
        property_id: PropertyId,
        old_name: String,
        new_name: String,
    },
    ChangeEncoding {
        object_type: ObjectTypeName,
        property_id: PropertyId,
        from_encoding: String,
        to_encoding: String,
    },
    TightenLaw {
        law_id: String,
    },
    AddAction {
        action_id: String,
    },
    DeprecateField {
        object_type: ObjectTypeName,
        property_id: PropertyId,
    },
}

fn present_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SemanticChangeOpWire {
    op: String,
    #[serde(default, deserialize_with = "present_option")]
    object_type: Option<Option<ObjectTypeName>>,
    #[serde(default, deserialize_with = "present_option")]
    property_id: Option<Option<PropertyId>>,
    #[serde(default, deserialize_with = "present_option")]
    property_type: Option<Option<String>>,
    #[serde(default)]
    default_value: Member,
    #[serde(default, deserialize_with = "present_option")]
    old_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_option")]
    new_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_option")]
    from_encoding: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_option")]
    to_encoding: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_option")]
    law_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_option")]
    action_id: Option<Option<String>>,
}

impl<'de> Deserialize<'de> for SemanticChangeOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        let wire = SemanticChangeOpWire::deserialize(deserializer)?;
        let allowed: &[&str] = match wire.op.as_str() {
            "add_field" => &["objectType", "propertyId", "propertyType", "defaultValue"],
            "rename_field" => &["objectType", "propertyId", "oldName", "newName"],
            "change_encoding" => &["objectType", "propertyId", "fromEncoding", "toEncoding"],
            "tighten_law" => &["lawId"],
            "add_action" => &["actionId"],
            "deprecate_field" => &["objectType", "propertyId"],
            other => {
                return Err(D::Error::unknown_variant(
                    other,
                    &[
                        "add_field",
                        "rename_field",
                        "change_encoding",
                        "tighten_law",
                        "add_action",
                        "deprecate_field",
                    ],
                ));
            }
        };

        let presence = [
            ("objectType", wire.object_type.is_some()),
            ("propertyId", wire.property_id.is_some()),
            ("propertyType", wire.property_type.is_some()),
            ("defaultValue", wire.default_value != Member::Absent),
            ("oldName", wire.old_name.is_some()),
            ("newName", wire.new_name.is_some()),
            ("fromEncoding", wire.from_encoding.is_some()),
            ("toEncoding", wire.to_encoding.is_some()),
            ("lawId", wire.law_id.is_some()),
            ("actionId", wire.action_id.is_some()),
        ];
        if let Some((field, _)) = presence
            .iter()
            .find(|(field, present)| *present && !allowed.contains(field))
        {
            return Err(D::Error::unknown_field(field, allowed));
        }

        let require =
            |slot: Option<Option<String>>, name: &'static str| -> Result<String, D::Error> {
                match slot {
                    None => Err(D::Error::missing_field(name)),
                    Some(None) => Err(D::Error::invalid_type(
                        serde::de::Unexpected::Unit,
                        &"a string",
                    )),
                    Some(Some(val)) => Ok(val),
                }
            };
        let require_obj_ty =
            |slot: Option<Option<ObjectTypeName>>| -> Result<ObjectTypeName, D::Error> {
                match slot {
                    None => Err(D::Error::missing_field("objectType")),
                    Some(None) => Err(D::Error::invalid_type(
                        serde::de::Unexpected::Unit,
                        &"an objectType string",
                    )),
                    Some(Some(val)) => Ok(val),
                }
            };
        let require_prop_id = |slot: Option<Option<PropertyId>>| -> Result<PropertyId, D::Error> {
            match slot {
                None => Err(D::Error::missing_field("propertyId")),
                Some(None) => Err(D::Error::invalid_type(
                    serde::de::Unexpected::Unit,
                    &"a propertyId string",
                )),
                Some(Some(val)) => Ok(val),
            }
        };

        match wire.op.as_str() {
            "add_field" => {
                let default_value = match wire.default_value {
                    Member::Absent => return Err(D::Error::missing_field("defaultValue")),
                    Member::Present(RuntimeValue::Null) => None,
                    Member::Present(value) => {
                        check_no_forbidden_keys(&value).map_err(D::Error::custom)?;
                        Some(value)
                    }
                };
                Ok(Self::AddField {
                    object_type: require_obj_ty(wire.object_type)?,
                    property_id: require_prop_id(wire.property_id)?,
                    property_type: require(wire.property_type, "propertyType")?,
                    default_value,
                })
            }
            "rename_field" => Ok(Self::RenameField {
                object_type: require_obj_ty(wire.object_type)?,
                property_id: require_prop_id(wire.property_id)?,
                old_name: require(wire.old_name, "oldName")?,
                new_name: require(wire.new_name, "newName")?,
            }),
            "change_encoding" => Ok(Self::ChangeEncoding {
                object_type: require_obj_ty(wire.object_type)?,
                property_id: require_prop_id(wire.property_id)?,
                from_encoding: require(wire.from_encoding, "fromEncoding")?,
                to_encoding: require(wire.to_encoding, "toEncoding")?,
            }),
            "tighten_law" => Ok(Self::TightenLaw {
                law_id: require(wire.law_id, "lawId")?,
            }),
            "add_action" => Ok(Self::AddAction {
                action_id: require(wire.action_id, "actionId")?,
            }),
            "deprecate_field" => Ok(Self::DeprecateField {
                object_type: require_obj_ty(wire.object_type)?,
                property_id: require_prop_id(wire.property_id)?,
            }),
            other => Err(D::Error::unknown_variant(other, &[])),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationRecord {
    pub format: String,
    pub migration_id: String,
    #[serde(deserialize_with = "required_nullable")]
    pub change_id: Option<String>,
    pub cell_id: CellId,
    pub epoch: u64,
    pub from_model_hash: String,
    pub to_model_hash: String,
    pub operations: Vec<SemanticChangeOp>,
    pub pre_state_root: String,
    pub post_state_root: String,
    pub applied_at_utc: UtcTimestamp,
}

impl MigrationRecord {
    pub fn check_operations(&self) -> Result<(), LogicalStateError> {
        for op in &self.operations {
            if let SemanticChangeOp::AddField {
                default_value: Some(value),
                ..
            } = op
            {
                check_no_forbidden_keys(value)?;
            }
        }
        Ok(())
    }

    pub fn commitment_hex(&self) -> Result<String, LogicalStateError> {
        check_v2_format(&self.format)?;
        check_utc_timestamp(self.applied_at_utc.as_str())?;
        self.check_operations()?;
        canonical_commitment_hex(DOMAIN_MIGRATION, self)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SplitForwardingPreimage {
    pub format: String,
    pub split_id: String,
    pub epoch: u64,
    pub from_cell: CellId,
    pub to_cell: CellId,
    pub object_type: ObjectTypeName,
    pub key: String,
    pub cutover_commit_seq: u64,
    pub cutover_commit_hash: String,
    pub preserved_origin_ref: NormalizedFactRef,
    pub forwarded_at_utc: UtcTimestamp,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SplitForwardingRecord {
    pub format: String,
    pub split_id: String,
    pub epoch: u64,
    pub from_cell: CellId,
    pub to_cell: CellId,
    pub object_type: ObjectTypeName,
    pub key: String,
    pub cutover_commit_seq: u64,
    pub cutover_commit_hash: String,
    pub preserved_origin_ref: NormalizedFactRef,
    pub forwarded_at_utc: UtcTimestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<RecordSignature>,
}

impl SplitForwardingRecord {
    #[must_use]
    pub fn preimage(&self) -> SplitForwardingPreimage {
        SplitForwardingPreimage {
            format: self.format.clone(),
            split_id: self.split_id.clone(),
            epoch: self.epoch,
            from_cell: self.from_cell.clone(),
            to_cell: self.to_cell.clone(),
            object_type: self.object_type.clone(),
            key: self.key.clone(),
            cutover_commit_seq: self.cutover_commit_seq,
            cutover_commit_hash: self.cutover_commit_hash.clone(),
            preserved_origin_ref: self.preserved_origin_ref.clone(),
            forwarded_at_utc: self.forwarded_at_utc.clone(),
        }
    }

    pub fn commitment_hex(&self) -> Result<String, LogicalStateError> {
        check_v2_format(&self.format)?;
        check_utc_timestamp(self.forwarded_at_utc.as_str())?;
        let preimage = self.preimage();
        canonical_commitment_hex(DOMAIN_SPLIT_FORWARD, &preimage)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }

    #[must_use]
    pub fn resolve_current_owner(
        &self,
        reference: &QualifiedFactRef,
        recording_cell: &CellId,
    ) -> Option<&CellId> {
        let normalized = reference.normalize_for_hash(recording_cell);
        if normalized == self.preserved_origin_ref {
            Some(&self.to_cell)
        } else {
            None
        }
    }
}
