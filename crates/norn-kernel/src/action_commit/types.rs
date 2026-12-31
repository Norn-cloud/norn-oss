use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionRoot, KeyName, ObjectTypeName, RuntimeValue, TraceContext};
use serde::{Deserialize, Serialize};

use super::v2_exec::seen::{SEEN_CHANGED, SEEN_CHANGED_MESSAGE, SeenRecords};
use crate::cell_host::{CommitReceipt, FactKey, FactVersion, JsonObject, JsonValue};
use crate::decision_commit::{DecisionRefusal, DecisionTurn};

pub use super::receipt::{ActionReferenceReads, ActionWriteLineage, WriteValueReads};

pub const ACTION_CALL_TYPE: &str = "norn.ActionCall";

pub const OWNED_ROWS_TYPE: &str = "norn.OwnedRows";

pub const ACTION_EFFECT_MUTATE_PARENT_WITH_ROWS: &str = "mutate_parent_with_rows";

pub const CONFIDENTIAL_REFUSED_EFFECT: &str = "v2_confidential_refused";

pub fn owned_rows_manifest_key(
    parent: &FactKey,
    collection_id: &str,
) -> Result<FactKey, norn_ir::canonical::CanonicalJsonError> {
    let digest = norn_ir::canonical::domain_hash_hex(
        b"norn.owned-rows-manifest-key.v1\0",
        &(
            parent.object_type.as_str(),
            parent.key.as_str(),
            collection_id,
        ),
    )?;
    Ok(FactKey::new(OWNED_ROWS_TYPE, digest))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionParameterPin {
    pub entry: String,
    pub object_type: ObjectTypeName,
    pub key: String,
    pub version: FactVersion,
    pub effective_at: String,
}

impl ActionParameterPin {
    pub(super) fn to_runtime_value(&self) -> RuntimeValue {
        RuntimeValue::Object(JsonObject::from([
            ("entry".to_owned(), RuntimeValue::String(self.entry.clone())),
            (
                "objectType".to_owned(),
                RuntimeValue::String(self.object_type.as_str().to_owned()),
            ),
            ("key".to_owned(), RuntimeValue::String(self.key.clone())),
            (
                "version".to_owned(),
                RuntimeValue::Number(norn_ir::Decimal::from(self.version.0)),
            ),
            (
                "effectiveAt".to_owned(),
                RuntimeValue::String(self.effective_at.clone()),
            ),
        ]))
    }

    pub(super) fn is_valid(&self) -> bool {
        !self.entry.is_empty() && !self.key.is_empty() && !self.effective_at.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ActionPrincipalInputs {
    pub values: BTreeMap<String, RuntimeValue>,
}

impl ActionPrincipalInputs {
    pub(super) fn to_runtime_value(&self) -> RuntimeValue {
        RuntimeValue::Object(self.values.clone())
    }
}

#[derive(Debug, Clone)]
pub struct ActionCall<'a> {
    pub action: &'a ActionRoot,
    pub action_artifact_id: &'a str,
    pub action_version: &'a str,
    pub scope: BTreeMap<String, String>,
    pub actor: String,
    pub approved_intent: Option<String>,
    pub input: JsonObject,
    pub idempotency_key: String,
    pub object_type: Option<ObjectTypeName>,
    pub turn: DecisionTurn,
    pub trace: Option<TraceContext>,
    pub seen: SeenRecords,
}

#[derive(Debug, Clone, Copy)]
pub struct ActionAuthzRequest<'a> {
    pub action: &'a ActionRoot,
    pub scope: &'a BTreeMap<String, String>,
    pub actor: &'a str,
    pub input: &'a JsonObject,
    pub target: &'a FactKey,
    pub target_values: Option<&'a JsonObject>,
}

#[derive(Debug, Clone, Copy)]
pub struct NamingSeriesInspectionRequest<'a> {
    pub action: &'a ActionRoot,
    pub scope: &'a BTreeMap<String, String>,
    pub actor: &'a str,
    pub object_type: &'a ObjectTypeName,
    pub series_owner: &'a ObjectTypeName,
    pub key_name: &'a KeyName,
}

#[derive(Debug, Clone, Copy)]
pub struct ActionReadAuthzRequest<'a> {
    pub action: &'a ActionRoot,
    pub scope: &'a BTreeMap<String, String>,
    pub actor: &'a str,
    pub input: &'a JsonObject,
    pub declared_type: &'a ObjectTypeName,
    pub target: &'a FactKey,
    pub target_values: Option<&'a JsonObject>,
}

#[derive(Debug, Clone, Copy)]
pub struct ActionReadTypeAuthzRequest<'a> {
    pub action: &'a ActionRoot,
    pub scope: &'a BTreeMap<String, String>,
    pub actor: &'a str,
    pub input: &'a JsonObject,
    pub object_type: &'a ObjectTypeName,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionDenial {
    Invisible,
    Forbidden { reason: String },
}

pub trait ActionAuthorizer {
    fn verifies_mandate(&self, _actor: &str, _evidence: &norn_ir::RuntimeObject) -> bool {
        false
    }

    fn supports_action_reference_lineage(&self, _action: &ActionRoot) -> bool {
        false
    }

    fn v2_policy(&self) -> Option<&super::v2_exec::V2Policy> {
        None
    }

    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial>;

    fn refuses_caller(&self, _request: &ActionAuthzRequest<'_>) -> bool {
        false
    }

    fn hides_target(&self, _request: &ActionAuthzRequest<'_>) -> bool {
        false
    }

    fn judged_fields(
        &self,
        _action: Option<&ActionRoot>,
        _object_type: &ObjectTypeName,
    ) -> Option<BTreeSet<String>> {
        None
    }

    fn can_inspect_naming_series(&self, _request: &NamingSeriesInspectionRequest<'_>) -> bool {
        false
    }

    fn authorize_read(&self, _request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Err(ActionDenial::Invisible)
    }

    fn reveals_marking(&self, _actor: &str, _marking_id: &str) -> bool {
        false
    }

    fn declassifies_marking(&self, _actor: &str, _marking_id: &str) -> bool {
        false
    }

    fn opens_outcome(&self) -> bool {
        false
    }

    fn tells_refused_outcome(&self) {}

    fn authorize_read_type(
        &self,
        _request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        Err(ActionDenial::Invisible)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDerivedValue {
    pub field: String,
    pub value: RuntimeValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionPreconditionOutcome {
    pub expression: String,
    pub satisfied: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionArtifactAttribution {
    pub action_artifact_id: String,
    pub action_version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ActionCallAttribution {
    pub artifact: Option<ActionArtifactAttribution>,
    pub effect_kind: Option<String>,
    pub rule_binding: Option<String>,
}

impl ActionCallAttribution {
    pub(super) fn for_call(
        call: &ActionCall<'_>,
        effect_kind: &str,
        rule_binding: Option<String>,
    ) -> Self {
        Self {
            artifact: Some(ActionArtifactAttribution {
                action_artifact_id: call.action_artifact_id.to_owned(),
                action_version: call.action_version.to_owned(),
            }),
            effect_kind: Some(effect_kind.to_owned()),
            rule_binding,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ActionCallRecord {
    pub action_id: String,
    pub attribution: ActionCallAttribution,
    pub object: FactKey,
    pub input: JsonObject,
    pub effective_input: Option<JsonObject>,
    pub derived_values: Vec<ActionDerivedValue>,
    pub precondition_outcomes: Vec<ActionPreconditionOutcome>,
    pub parameter_pins: Vec<ActionParameterPin>,
    pub actor: String,
    pub turn: String,
    pub transition: String,
    pub from: String,
    pub to: String,
    pub row_operations: Vec<JsonValue>,
    pub trace: Option<TraceContext>,
    pub principal_inputs: Option<ActionPrincipalInputs>,
    pub claim_binding: ClaimBinding,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum ClaimBinding {
    #[default]
    Unclaimed,
    Delta(norn_ir::function::Digest),
}

impl ClaimBinding {
    #[must_use]
    pub const fn digest(&self) -> Option<&norn_ir::function::Digest> {
        match self {
            Self::Unclaimed => None,
            Self::Delta(digest) => Some(digest),
        }
    }
}

pub(super) fn trace_identity(
    trace: Option<&TraceContext>,
) -> Option<crate::replay_decision::TraceIdentity<'_>> {
    trace.map(|trace| {
        let TraceContext {
            trace_id,
            intent_ref,
            session_digest,
        } = trace;
        crate::replay_decision::TraceIdentity {
            trace_id: trace_id.as_str(),
            intent_ref: intent_ref.as_deref(),
            session_digest: session_digest
                .as_ref()
                .map(norn_ir::function::Digest::as_str),
        }
    })
}

impl ActionCallRecord {
    #[must_use]
    pub const fn schema_json() -> &'static str {
        include_str!("../../schema/action_call_record.schema.json")
    }

    #[must_use]
    pub fn action_artifact_id(&self) -> Option<&str> {
        self.attribution
            .artifact
            .as_ref()
            .map(|artifact| artifact.action_artifact_id.as_str())
    }

    #[must_use]
    pub fn action_version(&self) -> Option<&str> {
        self.attribution
            .artifact
            .as_ref()
            .map(|artifact| artifact.action_version.as_str())
    }

    #[must_use]
    pub fn effect_kind(&self) -> Option<&str> {
        self.attribution.effect_kind.as_deref()
    }

    #[must_use]
    pub fn rule_binding(&self) -> Option<&str> {
        self.attribution.rule_binding.as_deref()
    }

    pub(super) fn call_identity(&self) -> crate::replay_decision::CallIdentity<'_> {
        crate::replay_decision::CallIdentity {
            action: self.action_id.as_str(),
            object_type: self.object.object_type.as_str(),
            object_key: self.object.key.as_str(),
            actor: self.actor.as_str(),
            rule_binding: self.attribution.rule_binding.as_deref(),
            trace: trace_identity(self.trace.as_ref()),
            claim_binding: self
                .claim_binding
                .digest()
                .map(norn_ir::function::Digest::as_str),
        }
    }

    pub(super) fn generated_call(&self) -> crate::replay_decision::GeneratedCall<'_> {
        crate::replay_decision::GeneratedCall {
            effect_kind: self.effect_kind(),
            action: self.action_id.as_str(),
            object_type: self.object.object_type.as_str(),
            object_key: self.object.key.as_str(),
            actor: self.actor.as_str(),
            trace: trace_identity(self.trace.as_ref()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActionOutcome {
    Committed {
        receipt: CommitReceipt,
        record: ActionCallRecord,
        target_version: FactVersion,
    },
    Replayed {
        record: ActionCallRecord,
    },
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ActionRefusal<X> {
    #[error("the action requires scope {key:?}")]
    MissingScope { key: String },
    #[error("action {action_id:?} has no executable action effect program")]
    UnsupportedEffect { action_id: String },
    #[error("the input does not satisfy the declared schema at {field:?}")]
    InvalidInput { field: String },
    #[error("required action slice entry {entry:?} is missing")]
    SliceObjectMissing { entry: String },
    #[error("action precondition read changed before commit at {key}")]
    StalePreconditionRead { key: FactKey, link: Option<String> },
    #[error("{SEEN_CHANGED_MESSAGE}")]
    SeenChanged {
        changed: BTreeMap<String, BTreeSet<String>>,
    },
    #[error("the target object was not found")]
    TargetNotFound,
    #[error("the action is not permitted ({reason})")]
    PermissionDenied { reason: String },
    #[error("the prepared commit is not the one this call's approval was granted for")]
    ApprovedIntentChanged,
    #[error("idempotency key {key:?} was already used for a different call of this action")]
    IdempotencyConflict { key: String },
    #[error("the action's receipt was refused: {}", reason.code())]
    ReceiptRefused {
        reason: crate::receipt_binding::ReceiptRefusal,
    },
    #[error("the v2 commit pipeline refused the call: {reason}")]
    V2Refused { reason: String },
    #[error("{}", refusal.message)]
    V2Domain {
        category: crate::refusal::RefusalCategory,
        refusal: Box<crate::refusal::Refusal>,
    },
    #[error(transparent)]
    Decision(DecisionRefusal<X>),
}

impl<X> ActionRefusal<X> {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::MissingScope { .. } => "action.missing_scope",
            Self::UnsupportedEffect { .. } => "action.unsupported_effect",
            Self::InvalidInput { .. } => "action.invalid_input",
            Self::SliceObjectMissing { .. } => "action.slice_object_missing",
            Self::StalePreconditionRead { .. } => "action.precondition_stale_read",
            Self::SeenChanged { .. } => SEEN_CHANGED,
            Self::TargetNotFound => "action.target_not_found",
            Self::PermissionDenied { .. } => "action.permission_denied",
            Self::ApprovedIntentChanged => "action.approved_intent_changed",
            Self::IdempotencyConflict { .. } => "action.idempotency_conflict",
            Self::ReceiptRefused { reason } => reason.code(),
            Self::V2Refused { .. } => "action.v2_refused",
            Self::V2Domain { .. } => "action.v2_domain",
            Self::Decision(refusal) => refusal.code(),
        }
    }
}

impl<X> From<DecisionRefusal<X>> for ActionRefusal<X> {
    fn from(refusal: DecisionRefusal<X>) -> Self {
        Self::Decision(refusal)
    }
}
