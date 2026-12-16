use std::collections::BTreeMap;

use norn_ir::{ActionRoot, KeyName, ObjectTypeName, RuntimeValue, TraceContext};
use serde::{Deserialize, Serialize};

use crate::cell_host::{CommitReceipt, FactKey, FactVersion, JsonObject, JsonValue};
use crate::decision_commit::{DecisionRefusal, DecisionTurn};

pub use super::receipt::{ActionReferenceReads, ActionWriteLineage, WriteValueReads};

#[doc = " Object type of the kernel's idempotency records of action calls (registered by host)."]
pub const ACTION_CALL_TYPE: &str = "norn.ActionCall";

#[doc = " Protected per-parent/collection manifest of stable child row ids and order."]
pub const OWNED_ROWS_TYPE: &str = "norn.OwnedRows";

#[doc = " Internal `ActionCall` effect marker for an admitted owned-row transaction."]
pub const ACTION_EFFECT_MUTATE_PARENT_WITH_ROWS: &str = "mutate_parent_with_rows";

#[doc = " Attribution `effect_kind` recorded on an `ActionCallRecord` when a"]
#[doc = " confidential-outcome call took a refused branch."]
pub const CONFIDENTIAL_REFUSED_EFFECT: &str = "v2_confidential_refused";

#[doc = " Deterministic internal manifest key for one parent-owned collection."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Canonical encoding of the tuple of identity strings failed."]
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

#[doc = " Effective-dated parameter pin retained on an [`ActionCallRecord`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionParameterPin {
    #[doc = " Declared parameter slice entry name."]
    pub entry: String,
    #[doc = " Object type of the resolved parameter row."]
    pub object_type: ObjectTypeName,
    #[doc = " Key of the resolved parameter row."]
    pub key: String,
    #[doc = " Exact version of the resolved parameter row."]
    pub version: FactVersion,
    #[doc = " Effective-at timestamp used to select the parameter row."]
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

#[doc = " Principal inputs retained on an [`ActionCallRecord`]."]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ActionPrincipalInputs {
    #[doc = " Resolved named principal input values."]
    pub values: BTreeMap<String, RuntimeValue>,
}

impl ActionPrincipalInputs {
    pub(super) fn to_runtime_value(&self) -> RuntimeValue {
        RuntimeValue::Object(self.values.clone())
    }
}

#[doc = " One call of an action, as the shell received it."]
#[derive(Debug, Clone)]
pub struct ActionCall<'a> {
    #[doc = " The admitted action definition."]
    pub action: &'a ActionRoot,
    #[doc = " The artifact id of the admitted action definition."]
    pub action_artifact_id: &'a str,
    #[doc = " The admitted action artifact's version."]
    pub action_version: &'a str,
    #[doc = " Explicit scope (`orgId`, `environmentId`, ...)."]
    pub scope: BTreeMap<String, String>,
    #[doc = " The calling actor's identity."]
    pub actor: String,
    #[doc = " The prepared-intent digest of the commit an approval of this call was"]
    #[doc = " granted for."]
    pub approved_intent: Option<String>,
    #[doc = " The caller's raw input."]
    pub input: JsonObject,
    #[doc = " The caller's idempotency key."]
    pub idempotency_key: String,
    #[doc = " Optional target subtype override."]
    pub object_type: Option<ObjectTypeName>,
    #[doc = " The turn the call commits in."]
    pub turn: DecisionTurn,
    #[doc = " Optional provenance trace context supplied by the caller."]
    pub trace: Option<TraceContext>,
}

#[doc = " What the authorizer is asked about one call."]
#[derive(Debug, Clone, Copy)]
pub struct ActionAuthzRequest<'a> {
    #[doc = " The action."]
    pub action: &'a ActionRoot,
    #[doc = " The call's scope."]
    pub scope: &'a BTreeMap<String, String>,
    #[doc = " The actor."]
    pub actor: &'a str,
    #[doc = " The call's input."]
    pub input: &'a JsonObject,
    #[doc = " The target object."]
    pub target: &'a FactKey,
    #[doc = " Trusted target values for this check."]
    pub target_values: Option<&'a JsonObject>,
}

#[doc = " Trusted metadata for permission to inspect naming-series failures."]
#[derive(Debug, Clone, Copy)]
pub struct NamingSeriesInspectionRequest<'a> {
    #[doc = " The admitted action."]
    pub action: &'a ActionRoot,
    #[doc = " The call's explicit scope."]
    pub scope: &'a BTreeMap<String, String>,
    #[doc = " The calling actor."]
    pub actor: &'a str,
    #[doc = " The concrete object type being created."]
    pub object_type: &'a ObjectTypeName,
    #[doc = " The ancestor that owns the series and its counter."]
    pub series_owner: &'a ObjectTypeName,
    #[doc = " The declared generated key."]
    pub key_name: &'a KeyName,
}

#[doc = " One object read on behalf of an action's declared slice."]
#[derive(Debug, Clone, Copy)]
pub struct ActionReadAuthzRequest<'a> {
    #[doc = " The action reading this object."]
    pub action: &'a ActionRoot,
    #[doc = " The call's explicit scope."]
    pub scope: &'a BTreeMap<String, String>,
    #[doc = " The calling actor."]
    pub actor: &'a str,
    #[doc = " The action input."]
    pub input: &'a JsonObject,
    #[doc = " The declared type named by the slice."]
    pub declared_type: &'a ObjectTypeName,
    #[doc = " The object being read."]
    pub target: &'a FactKey,
    #[doc = " The trusted committed values, or `None` when absent."]
    pub target_values: Option<&'a JsonObject>,
}

#[doc = " The collection-level read gate checked before loading a declared slice."]
#[derive(Debug, Clone, Copy)]
pub struct ActionReadTypeAuthzRequest<'a> {
    #[doc = " The action reading this type."]
    pub action: &'a ActionRoot,
    #[doc = " The call's explicit scope."]
    pub scope: &'a BTreeMap<String, String>,
    #[doc = " The calling actor."]
    pub actor: &'a str,
    #[doc = " The action input."]
    pub input: &'a JsonObject,
    #[doc = " The declared type being read."]
    pub object_type: &'a ObjectTypeName,
}

#[doc = " Why the authorizer denies a call."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionDenial {
    #[doc = " The actor may not see the target: reported as not-found."]
    Invisible,
    #[doc = " The actor may see the target but not perform the action."]
    Forbidden {
        #[doc = " The authorizer's stable reason code."]
        reason: String,
    },
}

#[doc = " The authorization stage of an action call."]
pub trait ActionAuthorizer {
    #[doc = " Proves that authorizing `action` inspects no stored values, relationships,"]
    #[doc = " historical actors, or live entitlements."]
    fn supports_action_reference_lineage(&self, _action: &ActionRoot) -> bool {
        false
    }

    #[doc = " The definitions a v2 action commits under beyond its own root."]
    fn v2_policy(&self) -> Option<&super::v2_exec::V2Policy> {
        None
    }

    #[doc = " Decides one call against the trusted current or proposed target values."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The [`ActionDenial`]."]
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial>;

    #[doc = " Grants disclosure of refusals from a generated-key create."]
    fn can_inspect_naming_series(&self, _request: &NamingSeriesInspectionRequest<'_>) -> bool {
        false
    }

    #[doc = " Authorizes reading one object in an action's slice."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns the read policy denial; the default is invisible."]
    fn authorize_read(&self, _request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Err(ActionDenial::Invisible)
    }

    #[doc = " Whether the verified `actor` holds `norn.reveal` authority for `marking_id`."]
    fn reveals_marking(&self, _actor: &str, _marking_id: &str) -> bool {
        false
    }

    #[doc = " Whether the verified `actor` holds `norn.declassify` authority for `marking_id`."]
    fn declassifies_marking(&self, actor: &str, marking_id: &str) -> bool {
        self.reveals_marking(actor, marking_id)
    }

    #[doc = " Authorizes access to the collection before loading one of its objects."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns the collection policy denial; the default is invisible."]
    fn authorize_read_type(
        &self,
        _request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        Err(ActionDenial::Invisible)
    }
}

#[doc = " One field produced by an ordered action input derivation."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDerivedValue {
    #[doc = " The derived field."]
    pub field: String,
    #[doc = " The exact runtime value written to the effective input."]
    pub value: RuntimeValue,
}

#[doc = " The successful outcome of one action precondition."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionPreconditionOutcome {
    #[doc = " The expression evaluated."]
    pub expression: String,
    #[doc = " Whether it held."]
    pub satisfied: bool,
}

#[doc = " Admitted action artifact identity recorded on an [`ActionCallRecord`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionArtifactAttribution {
    #[doc = " The action artifact that was admitted when the call committed."]
    pub action_artifact_id: String,
    #[doc = " The action artifact version that was admitted when the call committed."]
    pub action_version: String,
}

#[doc = " Admitted artifact, effect, and rule attribution recorded on an [`ActionCallRecord`]."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ActionCallAttribution {
    #[doc = " Admitted action artifact and version."]
    pub artifact: Option<ActionArtifactAttribution>,
    #[doc = " The effect program that committed this call."]
    pub effect_kind: Option<String>,
    #[doc = " Exact writer closure, action, scope and world identity."]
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

#[doc = " The idempotency record of a committed call (the values of its"]
#[doc = " [`ACTION_CALL_TYPE`] object)."]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ActionCallRecord {
    #[doc = " The action."]
    pub action_id: String,
    #[doc = " Admitted artifact, effect, and rule attribution."]
    pub attribution: ActionCallAttribution,
    #[doc = " The target object."]
    pub object: FactKey,
    #[doc = " The call's input."]
    pub input: JsonObject,
    #[doc = " The final input after ordered derivations."]
    pub effective_input: Option<JsonObject>,
    #[doc = " The values produced by each derivation, in declaration order."]
    pub derived_values: Vec<ActionDerivedValue>,
    #[doc = " Successful precondition results, in declaration order."]
    pub precondition_outcomes: Vec<ActionPreconditionOutcome>,
    #[doc = " Effective-dated parameter pins."]
    pub parameter_pins: Vec<ActionParameterPin>,
    #[doc = " The actor."]
    pub actor: String,
    #[doc = " The turn the call committed in."]
    pub turn: String,
    #[doc = " The fired transition."]
    pub transition: String,
    #[doc = " The state it left."]
    pub from: String,
    #[doc = " The state it entered."]
    pub to: String,
    #[doc = " Normalized row operations committed by a parent-and-rows action."]
    pub row_operations: Vec<JsonValue>,
    #[doc = " Optional provenance trace context supplied by the caller."]
    pub trace: Option<TraceContext>,
    #[doc = " Principal inputs retained on replay."]
    pub principal_inputs: Option<ActionPrincipalInputs>,
    #[doc = " The claim delta the call binds."]
    pub claim_binding: ClaimBinding,
}

#[doc = " The claim delta an [`ActionCallRecord`] binds."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum ClaimBinding {
    #[doc = " A v1 call: it consumes, produces and pins no claim."]
    #[default]
    Unclaimed,
    #[doc = " A v2 call: the canonical digest of its claim delta."]
    Delta(norn_ir::function::Digest),
}

impl ClaimBinding {
    #[doc = " The bound claim-delta digest, if any."]
    #[must_use]
    pub const fn digest(&self) -> Option<&norn_ir::function::Digest> {
        match self {
            Self::Unclaimed => None,
            Self::Delta(digest) => Some(digest),
        }
    }
}

type RecordIdentity<'a> = crate::replay_decision::CallIdentity<
    &'a String,
    &'a FactKey,
    &'a JsonObject,
    (
        &'a Option<String>,
        &'a Option<TraceContext>,
        &'a ClaimBinding,
    ),
>;

impl ActionCallRecord {
    #[doc = " Generated JSON Schema of this record's wire contract."]
    #[must_use]
    pub const fn schema_json() -> &'static str {
        include_str!("../../schema/action_call_record.schema.json")
    }

    #[doc = " The admitted action artifact id recorded on this call, if present."]
    #[must_use]
    pub fn action_artifact_id(&self) -> Option<&str> {
        self.attribution
            .artifact
            .as_ref()
            .map(|artifact| artifact.action_artifact_id.as_str())
    }

    #[doc = " The admitted action artifact version recorded on this call, if present."]
    #[must_use]
    pub fn action_version(&self) -> Option<&str> {
        self.attribution
            .artifact
            .as_ref()
            .map(|artifact| artifact.action_version.as_str())
    }

    #[doc = " The effect program recorded on this call, if present."]
    #[must_use]
    pub fn effect_kind(&self) -> Option<&str> {
        self.attribution.effect_kind.as_deref()
    }

    #[doc = " The `TXN-RULE-1` rule binding recorded on this call, if present."]
    #[must_use]
    pub fn rule_binding(&self) -> Option<&str> {
        self.attribution.rule_binding.as_deref()
    }

    pub(super) fn binds_same_call(&self, other: &Self) -> bool {
        crate::replay_decision::same_call(&self.call_identity(), &other.call_identity())
    }

    const fn call_identity(&self) -> RecordIdentity<'_> {
        crate::replay_decision::CallIdentity {
            action: &self.action_id,
            object: &self.object,
            input: &self.input,
            actor: &self.actor,
            rule_binding: (
                &self.attribution.rule_binding,
                &self.trace,
                &self.claim_binding,
            ),
        }
    }

    pub(super) fn binds_same_generated_call(
        &self,
        action_id: &str,
        object_type: &ObjectTypeName,
        input: &JsonObject,
        actor: &str,
        trace: Option<&TraceContext>,
    ) -> bool {
        self.action_id == action_id
            && self.object.object_type == *object_type
            && self.input == *input
            && self.actor == actor
            && self.trace.as_ref() == trace
    }
}

#[doc = " What an accepted call did."]
#[derive(Debug, Clone, PartialEq)]
pub enum ActionOutcome {
    #[doc = " The transition committed now."]
    Committed {
        #[doc = " The commit's receipt (ledger position and written versions)."]
        receipt: CommitReceipt,
        #[doc = " The call's record, as written."]
        record: ActionCallRecord,
        #[doc = " Exact target version at `receipt.seq`."]
        target_version: FactVersion,
    },
    #[doc = " An exact retry of a committed call: nothing new was committed."]
    Replayed {
        #[doc = " The original call's record."]
        record: ActionCallRecord,
    },
}

#[doc = " Why an action call was refused. Nothing was committed."]
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ActionRefusal<X> {
    #[doc = " A scope key the action requires is missing or blank."]
    #[error("the action requires scope {key:?}")]
    MissingScope {
        #[doc = " The missing key."]
        key: String,
    },
    #[doc = " The action's effect program is not executable on this path."]
    #[error("action {action_id:?} has no executable action effect program")]
    UnsupportedEffect {
        #[doc = " The action."]
        action_id: String,
    },
    #[doc = " The input does not satisfy the declared schema."]
    #[error("the input does not satisfy the declared schema at {field:?}")]
    InvalidInput {
        #[doc = " The field name."]
        field: String,
    },
    #[doc = " A visible, required single-object slice entry does not exist."]
    #[error("required action slice entry {entry:?} is missing")]
    SliceObjectMissing {
        #[doc = " The declared entry."]
        entry: String,
    },
    #[doc = " A precondition's fact or adjacency read changed before commit."]
    #[error("action precondition read changed before commit at {key}")]
    StalePreconditionRead {
        #[doc = " The stale object or adjacency source."]
        key: FactKey,
        #[doc = " The link name when the stale read was a complete adjacency set."]
        link: Option<String>,
    },
    #[doc = " The target does not exist, or the actor may not see it."]
    #[error("the target object was not found")]
    TargetNotFound,
    #[doc = " The actor may see the target but not perform the action."]
    #[error("the action is not permitted ({reason})")]
    PermissionDenied {
        #[doc = " The authorizer's reason code."]
        reason: String,
    },
    #[doc = " AUTH-INDEPENDENT-PERSON: the commit differs from the one the"]
    #[doc = " call's approval was granted for."]
    #[error("the prepared commit is not the one this call's approval was granted for")]
    ApprovedIntentChanged,
    #[doc = " The idempotency key was already used for a different call."]
    #[error("idempotency key {key:?} was already used for a different call of this action")]
    IdempotencyConflict {
        #[doc = " The key."]
        key: String,
    },
    #[doc = " RECEIPT-EFFECT-1: the referenced receipt cannot be consumed."]
    #[error("the action's receipt was refused: {}", reason.code())]
    ReceiptRefused {
        #[doc = " Why."]
        reason: crate::receipt_binding::ReceiptRefusal,
    },
    #[doc = " The v2 commit pipeline refused the turn."]
    #[error("the v2 commit pipeline refused the call: {reason}")]
    V2Refused {
        #[doc = " Why."]
        reason: String,
    },
    #[doc = " A v2 action refused under its own declared code and payload."]
    #[error("{}", refusal.message)]
    V2Domain {
        #[doc = " The declared category."]
        category: crate::refusal::RefusalCategory,
        #[doc = " The typed refusal."]
        refusal: Box<crate::refusal::Refusal>,
    },
    #[doc = " Refused by the decision-commit path."]
    #[error(transparent)]
    Decision(DecisionRefusal<X>),
}

impl<X> ActionRefusal<X> {
    #[doc = " Stable machine-readable code of the refusal."]
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::MissingScope { .. } => "action.missing_scope",
            Self::UnsupportedEffect { .. } => "action.unsupported_effect",
            Self::InvalidInput { .. } => "action.invalid_input",
            Self::SliceObjectMissing { .. } => "action.slice_object_missing",
            Self::StalePreconditionRead { .. } => "action.precondition_stale_read",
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

impl crate::replay_decision::RecordedCall for ActionCallRecord {
    fn same_call(&self, call: &Self) -> bool {
        self.binds_same_call(call)
    }
}
