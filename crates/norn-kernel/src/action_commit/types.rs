use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionRoot, KeyName, ObjectTypeName, RuntimeValue, TraceContext};
use serde::{Deserialize, Serialize};

pub use super::parameter::ActionParameterPin;
use crate::action::ActionCommandRejection;
use crate::cell_host::{
    CommitReceipt, FactKey, FactState, FactVersion, JsonObject, JsonValue, LinkReadExpectation,
    PredicateReadExpectation,
};
use crate::decision_commit::{DecisionRefusal, DecisionTurn, FactSlice};
use crate::envelope::TurnEnvelopeMeter;
use crate::limits::EnvelopeLimits;
use crate::naming_series::SeriesCandidate;
use crate::principal_inputs::UnresolvedPrincipalInput;

pub use super::receipt::{ActionReferenceReads, ActionWriteLineage, WriteValueReads};

/// Object type of the kernel's idempotency records of action calls (registered by host).
pub const ACTION_CALL_TYPE: &str = "norn.ActionCall";

/// Protected per-parent/collection manifest of stable child row ids and order.
pub const OWNED_ROWS_TYPE: &str = "norn.OwnedRows";

/// Internal `ActionCall` effect marker for an admitted owned-row transaction.
pub const ACTION_EFFECT_MUTATE_PARENT_WITH_ROWS: &str = "mutate_parent_with_rows";

/// Attribution `effect_kind` recorded on an `ActionCallRecord` when a
/// confidential-outcome call took a refused branch.
pub const CONFIDENTIAL_REFUSED_EFFECT: &str = "v2_confidential_refused";

/// Deterministic internal manifest key for one parent-owned collection.
///
/// The Norn1 canonical digest keeps the storage key bounded independently of
/// the parent key size. The manifest body retains the full identity and is
/// checked on load, so a digest collision fails closed.
///
/// # Errors
/// Canonical encoding of the tuple of identity strings failed.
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

/// One call of an action, as the shell received it.
#[derive(Debug, Clone)]
pub struct ActionCall<'a> {
    /// The admitted action definition.
    pub action: &'a ActionRoot,
    /// The artifact id of the admitted action definition.
    pub action_artifact_id: &'a str,
    /// The admitted action artifact's version.
    pub action_version: &'a str,
    /// Explicit scope (`orgId`, `environmentId`, ...).
    pub scope: BTreeMap<String, String>,
    /// The calling actor's identity.
    pub actor: String,
    /// The prepared-intent digest ([`super::prepare_action_intent`]) of the
    /// commit an approval of this call was granted for, read by the host from
    /// its approval record. The call commits only as exactly that commit.
    pub approved_intent: Option<String>,
    /// The caller's raw input. The kernel derives and validates its effective
    /// input while retaining this value for idempotency and delegation
    /// binding.
    pub input: JsonObject,
    /// The caller's idempotency key.
    pub idempotency_key: String,
    /// The target's own type when it is a subtype of the effect's
    /// `objectKind`; `None` means the `objectKind` itself.
    pub object_type: Option<ObjectTypeName>,
    /// The turn the call commits in (identity, logical time, world, and the
    /// consumed delivery, if any).
    pub turn: DecisionTurn,
    /// Optional provenance trace context supplied by the caller.
    pub trace: Option<TraceContext>,
}

/// What the authorizer is asked about one call.
#[derive(Debug, Clone, Copy)]
pub struct ActionAuthzRequest<'a> {
    /// The action.
    pub action: &'a ActionRoot,
    /// The call's scope.
    pub scope: &'a BTreeMap<String, String>,
    /// The actor.
    pub actor: &'a str,
    /// The call's input.
    pub input: &'a JsonObject,
    /// The target object.
    pub target: &'a FactKey,
    /// Trusted target values for this check. The kernel supplies committed
    /// values for current-state authorization and canonical proposed values
    /// for post-write authorization. `None` means the target is absent during
    /// a current-state check; a create proposal is always supplied as `Some`.
    pub target_values: Option<&'a JsonObject>,
}

/// Trusted metadata for permission to inspect naming-series failures.
///
/// This request has no generated target: allocation may have failed before a
/// valid key exists. Granting diagnostic access does not authorize a create.
#[derive(Debug, Clone, Copy)]
pub struct NamingSeriesInspectionRequest<'a> {
    /// The admitted action.
    pub action: &'a ActionRoot,
    /// The call's explicit scope.
    pub scope: &'a BTreeMap<String, String>,
    /// The calling actor.
    pub actor: &'a str,
    /// The concrete object type being created.
    pub object_type: &'a ObjectTypeName,
    /// The ancestor that owns the series and its counter.
    pub series_owner: &'a ObjectTypeName,
    /// The declared generated key.
    pub key_name: &'a KeyName,
}

/// One object read on behalf of an action's declared precondition slice.
#[derive(Debug, Clone, Copy)]
pub struct ActionReadAuthzRequest<'a> {
    /// The action whose precondition reads this object.
    pub action: &'a ActionRoot,
    /// The call's explicit scope.
    pub scope: &'a BTreeMap<String, String>,
    /// The calling actor.
    pub actor: &'a str,
    /// The final, derived action input.
    pub input: &'a JsonObject,
    /// The type named by the slice declaration. This can be a base type while
    /// `target` carries the concrete subtype returned by the host.
    pub declared_type: &'a ObjectTypeName,
    /// The object whose values are used by a precondition.
    pub target: &'a FactKey,
    /// The trusted committed values, or `None` when the object is absent.
    pub target_values: Option<&'a JsonObject>,
}

/// The collection-level read gate checked before loading a declared slice
/// object or enumerating a link target set.
#[derive(Debug, Clone, Copy)]
pub struct ActionReadTypeAuthzRequest<'a> {
    /// The action whose precondition reads this type.
    pub action: &'a ActionRoot,
    /// The call's explicit scope.
    pub scope: &'a BTreeMap<String, String>,
    /// The calling actor.
    pub actor: &'a str,
    /// The final, derived action input.
    pub input: &'a JsonObject,
    /// The declared type being read.
    pub object_type: &'a ObjectTypeName,
}

impl ActionReadTypeAuthzRequest<'_> {
    /// Whether this type gate also covers an aggregate or a list slice.
    #[must_use]
    pub fn is_multi_row(&self) -> bool {
        self.action
            .aggregates
            .iter()
            .any(|aggregate| aggregate.object_type == *self.object_type)
            || self
                .action
                .slice
                .iter()
                .any(|entry| entry.is_list() && entry.object_type == *self.object_type)
    }
}

/// Why the authorizer denies a call.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionDenial {
    /// The actor may not see the target: reported as not-found.
    Invisible,
    /// The actor may see the target but not perform the action.
    Forbidden {
        /// The authorizer's stable reason code (for example the failing
        /// conjunct of the PDP's AND rule).
        reason: String,
    },
}

/// The authorization stage of an action call. The kernel never evaluates
/// policy itself; the shell adapts its policy decision point (the
/// `norn-authz` Cedar PDP) to this trait.
pub trait ActionAuthorizer {
    /// Proves that authorizing `action` and its slice reads inspects no stored
    /// values, relationships, historical actors, or live entitlements.
    /// Policies for other actions need not classify an independent reference.
    /// Unknown authorizers retain whole-object information lineage.
    fn supports_action_reference_lineage(&self, _action: &ActionRoot) -> bool {
        false
    }

    /// The definitions a v2 action commits under beyond its own root: the
    /// declared markings, property markings, links and write laws. `None`
    /// refuses every v2 action.
    fn v2_policy(&self) -> Option<&super::v2_exec::V2Policy> {
        None
    }

    /// Decides one call against the trusted current or proposed target values
    /// in `request`. Existing targets are checked in both states before
    /// commit; replay checks use current state only.
    ///
    /// # Errors
    ///
    /// The [`ActionDenial`].
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial>;

    /// Grants disclosure of refusals from a generated-key create, including
    /// private counter state. Defaults to concealment. Adapters must separately
    /// authorize this diagnostic permission for the actor, scope, and series;
    /// the actual generated object still requires normal authorization.
    fn can_inspect_naming_series(&self, _request: &NamingSeriesInspectionRequest<'_>) -> bool {
        false
    }

    /// Authorizes reading one object in an action's precondition slice.
    /// Implementations default to deny; a shell must opt into its ordinary
    /// object-read policy explicitly.
    ///
    /// # Errors
    ///
    /// Returns the read policy denial; the default is invisible.
    fn authorize_read(&self, _request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Err(ActionDenial::Invisible)
    }

    /// PRIVACY-2: whether the verified `actor` holds `norn.reveal` authority for
    /// `marking_id`. Defaults to deny (fail closed).
    fn reveals_marking(&self, _actor: &str, _marking_id: &str) -> bool {
        false
    }

    /// Whether the verified `actor` holds `norn.declassify` (or `norn.reveal`)
    /// authority to trigger audited declassifications of `marking_id` without
    /// read-reveal clearance. Defaults to [`Self::reveals_marking`].
    fn declassifies_marking(&self, actor: &str, marking_id: &str) -> bool {
        self.reveals_marking(actor, marking_id)
    }

    /// Authorizes access to the collection before the kernel loads one of its
    /// objects. The default fails closed.
    ///
    /// # Errors
    ///
    /// Returns the collection policy denial; the default is invisible.
    fn authorize_read_type(
        &self,
        _request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        Err(ActionDenial::Invisible)
    }

    /// PRINCIPAL-INPUT-1: resolves the declared principal inputs of the
    /// action's pinned decision from the verified principal and the PDP,
    /// never from the call. The default resolves nothing (fail closed).
    ///
    /// # Errors
    ///
    /// The first declared input that cannot be resolved.
    fn resolve_principal_inputs(
        &self,
        request: &crate::principal_inputs::PrincipalInputsRequest<'_>,
    ) -> Result<crate::principal_inputs::ActionPrincipalInputs, UnresolvedPrincipalInput> {
        Err(UnresolvedPrincipalInput {
            input: request
                .inputs
                .first()
                .map_or_default(|input| input.name.clone()),
        })
    }
}

/// One field produced by an ordered action input derivation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDerivedValue {
    /// The derived field.
    pub field: String,
    /// The exact runtime value written to the effective input. Preserve source
    /// text and use an exact-number JSON parser; JavaScript `JSON.parse` may
    /// lose precision.
    pub value: RuntimeValue,
}

/// The successful outcome of one action precondition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionPreconditionOutcome {
    /// The expression evaluated.
    pub expression: String,
    /// Whether it held (successful records contain only `true`).
    pub satisfied: bool,
}

/// The result of applying ordered derivations and validating the final input.
#[derive(Debug, PartialEq)]
pub struct ActionInputPreparation<'a> {
    pub(super) schema: norn_expr::schema::Schema,
    pub(super) action: &'a ActionRoot,
    pub(super) raw_input: &'a JsonObject,
    pub(super) action_artifact_id: Option<&'a str>,
    pub(super) action_version: Option<&'a str>,
    pub(super) actor: Option<String>,
    pub(super) effective_input: JsonObject,
    pub(super) derived_values: Vec<ActionDerivedValue>,
    pub(super) remaining_fuel: norn_expr::TurnFuel,
    pub(super) receipt_evidence_bytes: usize,
    pub(super) precondition_outcomes: Vec<ActionPreconditionOutcome>,
}

impl ActionInputPreparation<'_> {
    pub(super) fn recorded_effective_input(&self) -> Option<JsonObject> {
        (!self.action.derive.is_empty() || self.effective_input != *self.raw_input)
            .then(|| self.effective_input.clone())
    }

    pub(super) fn matches_call(&self, call: &ActionCall<'_>) -> bool {
        self.action == call.action
            && self.raw_input == &call.input
            && self.action_artifact_id == Some(call.action_artifact_id)
            && self.action_version == Some(call.action_version)
            && self.actor.as_deref() == Some(call.actor.as_str())
    }

    /// The caller input after all derivations, before the action reads facts.
    #[must_use]
    pub const fn effective_input(&self) -> &JsonObject {
        &self.effective_input
    }

    /// The ordered values each derivation produced.
    #[must_use]
    pub fn derived_values(&self) -> &[ActionDerivedValue] {
        &self.derived_values
    }

    /// The ordered outcomes of all successful preconditions.
    #[must_use]
    pub fn precondition_outcomes(&self) -> &[ActionPreconditionOutcome] {
        &self.precondition_outcomes
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ActionDerivedValueRef<'a> {
    pub(super) field: &'a str,
    pub(super) value: &'a RuntimeValue,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ActionPreconditionOutcomeRef<'a> {
    pub(super) expression: &'a str,
    pub(super) satisfied: bool,
}

/// Admitted action artifact identity recorded on an [`ActionCallRecord`].
///
/// Always carries both `action_artifact_id` and `action_version` together so
/// half-populated attribution is unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionArtifactAttribution {
    /// The action artifact that was admitted when the call committed.
    pub action_artifact_id: String,
    /// The action artifact version that was admitted when the call committed.
    pub action_version: String,
}

/// Admitted artifact, effect, and rule attribution recorded on an [`ActionCallRecord`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ActionCallAttribution {
    /// Admitted action artifact and version. Missing only on records written
    /// before action attribution was recorded.
    pub artifact: Option<ActionArtifactAttribution>,
    /// The effect program that committed this call. Missing in legacy records
    /// written before effect attribution and interpreted as `fire_transition`.
    pub effect_kind: Option<String>,
    /// TXN-RULE-1: exact writer closure, action, scope and world identity.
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

/// The idempotency record of a committed call (the values of its
/// [`ACTION_CALL_TYPE`] object).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ActionCallRecord {
    /// The action.
    pub action_id: String,
    /// Admitted artifact, effect, and rule attribution.
    pub attribution: ActionCallAttribution,
    /// The target object.
    pub object: FactKey,
    /// The call's input.
    pub input: JsonObject,
    /// The final input after ordered derivations. Legacy records use `input`.
    /// Preserve source text and use an exact-number JSON parser for its values;
    /// JavaScript `JSON.parse` may lose precision.
    pub effective_input: Option<JsonObject>,
    /// The values produced by each derivation, in declaration order.
    pub derived_values: Vec<ActionDerivedValue>,
    /// Successful precondition results, in declaration order.
    pub precondition_outcomes: Vec<ActionPreconditionOutcome>,
    /// Effective-dated parameter pins resolved by declared parameter slices
    /// (PARAM-EXACT-1, PARAM-BOUND-1).
    pub parameter_pins: Vec<ActionParameterPin>,
    /// The actor.
    pub actor: String,
    /// The turn the call committed in.
    pub turn: String,
    /// The fired transition.
    pub transition: String,
    /// The state it left.
    pub from: String,
    /// The state it entered.
    pub to: String,
    /// Normalized row operations committed by a parent-and-rows action.
    pub row_operations: Vec<JsonValue>,
    /// Optional provenance trace context supplied by the caller.
    pub trace: Option<TraceContext>,
    /// PRINCIPAL-INPUT-1: the principal inputs resolved for the pinned
    /// decision. Replay reads them here; they are never resolved again.
    pub principal_inputs: Option<crate::principal_inputs::ActionPrincipalInputs>,
    /// The claim delta the call binds. An exact retry must bind the same
    /// delta to replay; a different delta is refused.
    pub claim_binding: ClaimBinding,
}

/// The claim delta an [`ActionCallRecord`] binds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum ClaimBinding {
    /// A v1 call: it consumes, produces and pins no claim.
    #[default]
    Unclaimed,
    /// A v2 call: the canonical digest of its claim delta.
    Delta(norn_ir::function::Digest),
}

impl ClaimBinding {
    /// The bound claim-delta digest, if any.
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
    /// Generated JSON Schema of this record's wire contract.
    /// The kernel's schema correspondence test regenerates and checks it.
    #[must_use]
    pub const fn schema_json() -> &'static str {
        include_str!("../../schema/action_call_record.schema.json")
    }

    /// The admitted action artifact id recorded on this call, if present.
    #[must_use]
    pub fn action_artifact_id(&self) -> Option<&str> {
        self.attribution
            .artifact
            .as_ref()
            .map(|artifact| artifact.action_artifact_id.as_str())
    }

    /// The admitted action artifact version recorded on this call, if present.
    #[must_use]
    pub fn action_version(&self) -> Option<&str> {
        self.attribution
            .artifact
            .as_ref()
            .map(|artifact| artifact.action_version.as_str())
    }

    /// The effect program recorded on this call, if present.
    #[must_use]
    pub fn effect_kind(&self) -> Option<&str> {
        self.attribution.effect_kind.as_deref()
    }

    /// The `TXN-RULE-1` rule binding recorded on this call, if present.
    #[must_use]
    pub fn rule_binding(&self) -> Option<&str> {
        self.attribution.rule_binding.as_deref()
    }

    pub(super) fn for_transition(
        call: &ActionCall<'_>,
        preparation: &ActionInputPreparation<'_>,
        target: &FactKey,
        transition: &norn_ir::TransitionId,
    ) -> Self {
        let action = call.action;
        Self {
            action_id: action.action_id.clone(),
            attribution: ActionCallAttribution::for_call(call, "fire_transition", None),
            object: target.clone(),
            input: call.input.clone(),
            effective_input: preparation.recorded_effective_input(),
            derived_values: preparation.derived_values.clone(),
            precondition_outcomes: Vec::new(),
            parameter_pins: Vec::new(),
            actor: call.actor.clone(),
            turn: call.turn.id.clone(),
            transition: transition.as_str().to_owned(),
            from: String::new(),
            to: String::new(),
            row_operations: Vec::new(),
            trace: call.trace.clone(),
            principal_inputs: None,
            claim_binding: ClaimBinding::Unclaimed,
        }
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

/// What an accepted call did.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionOutcome {
    /// The transition committed now.
    Committed {
        /// The commit's receipt (ledger position and written versions).
        receipt: CommitReceipt,
        /// The call's record, as written.
        record: ActionCallRecord,
        /// Exact target version at `receipt.seq` (written or CAS-verified read).
        target_version: FactVersion,
    },
    /// An exact retry of a committed call: nothing new was committed.
    Replayed {
        /// The original call's record.
        record: ActionCallRecord,
    },
}

/// Why an action call was refused. Nothing was committed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ActionRefusal<X> {
    /// No organization scope, or a blank identity field.
    #[error("action call refused: {0}")]
    Command(#[source] ActionCommandRejection),
    /// A scope key the action requires is missing or blank.
    #[error("the action requires scope {key:?}")]
    MissingScope {
        /// The missing key.
        key: String,
    },
    /// The action's effect program is not executable on this path.
    #[error("action {action_id:?} has no executable action effect program")]
    UnsupportedEffect {
        /// The action.
        action_id: String,
    },
    /// PRINCIPAL-INPUT-1: a declared principal input could not be resolved.
    /// Names the input; never carries a value. There is no default.
    #[error("principal input {input:?} could not be resolved")]
    PrincipalInputUnavailable {
        /// The declared input.
        input: String,
    },
    /// A synchronous writer escaped its closed declared effect set.
    #[error("synchronous action writer refused: {reason}")]
    UncheckedWriter {
        /// The refused writer contract.
        reason: String,
    },
    /// The input does not name the target.
    #[error("the input does not satisfy the declared schema at {field:?}")]
    InvalidInput {
        /// The `objectIdField`.
        field: String,
    },
    /// An ordered derivation failed or produced a value that could not be
    /// represented by the admitted expression profile.
    #[error("input derivation for {field:?} failed ({reason})")]
    DerivationFailed {
        /// The field being derived.
        field: String,
        /// The derivation source.
        expression: String,
        /// Why the expression failed.
        reason: String,
    },
    /// A caller input or evidence payload exceeds the shared action bound.
    #[error("action {subject} is {actual_bytes} bytes; the limit is {max_bytes} bytes")]
    InputBoundExceeded {
        /// The bounded payload name.
        subject: String,
        /// Its canonical size.
        actual_bytes: usize,
        /// The maximum admitted size.
        max_bytes: usize,
    },
    /// Action or row expressions exhausted the shared action expression fuel.
    #[error("action expression evaluation exceeded the {limit}-unit budget")]
    ExpressionBudgetExceeded {
        /// The action's shared fuel ceiling.
        limit: u64,
    },
    /// The declared read slice exceeded the slice profile or a host could
    /// not provide a bounded, atomicity-safe adjacency snapshot.
    #[error("action read slice was refused at {entry:?}: {reason}")]
    SliceUnavailable {
        /// The slice entry being loaded.
        entry: String,
        /// The safe refusal detail.
        reason: String,
    },
    /// An aggregate input matched more objects than its declared bound.
    #[error("aggregate {aggregate:?} matched more than {max_items} objects")]
    AggregateBoundExceeded {
        /// The declared aggregate.
        aggregate: String,
        /// Its declared bound.
        max_items: u32,
    },
    /// An aggregate input's matches outgrew the slice's byte bound.
    #[error("aggregate {aggregate:?} matched more than {max_bytes} canonical bytes")]
    AggregateBytesExceeded {
        /// The declared aggregate.
        aggregate: String,
        /// The slice's canonical byte bound.
        max_bytes: u64,
    },
    /// An aggregate input could not be read or folded exactly.
    #[error("aggregate {aggregate:?} was refused: {reason}")]
    AggregateUnavailable {
        /// The declared aggregate.
        aggregate: String,
        /// The safe refusal detail.
        reason: String,
    },
    /// A visible, required single-object slice entry does not exist.
    #[error("required action slice entry {entry:?} is missing")]
    SliceObjectMissing {
        /// The declared entry.
        entry: String,
    },
    /// PARAM-EXACT-1 / PARAM-BOUND-1: effective-dated parameter resolution refused.
    #[error("parameter slice {entry:?} refused ({reason})")]
    ParameterRefused {
        /// The declared parameter slice entry.
        entry: String,
        /// The canonical parameter resolution error.
        error: norn_checker::parameter::ParameterError,
        /// Safe refusal detail.
        reason: String,
    },
    /// A precondition's fact or adjacency read changed before commit.
    #[error("action precondition read changed before commit at {key}")]
    StalePreconditionRead {
        /// The stale object or adjacency source.
        key: FactKey,
        /// The link name when the stale read was a complete adjacency set.
        link: Option<String>,
    },
    /// The objects an aggregate input folded over changed before commit.
    #[error("aggregate read over {object_type:?} changed before commit")]
    StaleAggregateRead {
        /// The aggregate's object type.
        object_type: ObjectTypeName,
    },
    /// A declared action or row precondition evaluated to `false`.
    #[error("precondition `{precondition}` does not hold ({})", .reason.as_deref().unwrap_or("false"))]
    PreconditionFailed {
        /// The precondition source.
        precondition: String,
        /// Always `None`; preparation, compilation, and runtime evaluator
        /// failures use [`Self::PreconditionEvaluationError`] instead.
        reason: Option<String>,
    },
    /// A declared action or row precondition failed to prepare or evaluate to a
    /// boolean (context/environment failure, compilation/admission refusal,
    /// runtime evaluator error, or non-boolean result).
    #[error("precondition `{precondition}` could not be evaluated ({reason})")]
    PreconditionEvaluationError {
        /// The precondition source, or empty when context/environment setup failed.
        precondition: String,
        /// Safe diagnostic detail describing why evaluation failed.
        reason: String,
    },
    /// The target does not exist, or the actor may not see it.
    #[error("the target object was not found")]
    TargetNotFound,
    /// The actor may see the target but not perform the action.
    #[error("the action is not permitted ({reason})")]
    PermissionDenied {
        /// The authorizer's reason code.
        reason: String,
    },
    /// AUTH-INDEPENDENT-PERSON: the commit differs from the one the
    /// call's approval was granted for.
    #[error("the prepared commit is not the one this call's approval was granted for")]
    ApprovedIntentChanged,
    /// The target is not of the effect's object kind or a subtype.
    #[error("the action fires on {expected}, but the target is a {actual}")]
    KindMismatch {
        /// The effect's object kind.
        expected: String,
        /// The target's type.
        actual: String,
    },
    /// The idempotency key was already used for a different call.
    #[error("idempotency key {key:?} was already used for a different call of this action")]
    IdempotencyConflict {
        /// The key.
        key: String,
    },
    /// The target does not satisfy the action's declared create/draft mode.
    #[error("the action's {mode} write mode does not hold ({reason})")]
    WriteModeFailed {
        /// The declared write mode.
        mode: String,
        /// Why the target failed the mode.
        reason: String,
    },
    /// RECEIPT-EFFECT-1: the referenced receipt cannot be consumed by this
    /// call (unknown, replayed, bound to another run or generation, not an
    /// accepted success, or its result does not fit the declared bindings).
    #[error("the action's receipt was refused: {}", reason.code())]
    ReceiptRefused {
        /// Why.
        reason: crate::receipt_binding::ReceiptRefusal,
    },
    /// The v2 commit pipeline refused the turn: its claim delta, a write
    /// law, or a host that does not enforce a v2 contract.
    #[error("the v2 commit pipeline refused the call: {reason}")]
    V2Refused {
        /// Why.
        reason: String,
    },
    /// A v2 action refused under its own declared code and payload: a
    /// guard, a write law, a claim, or the caller's label clearance.
    #[error("{}", refusal.message)]
    V2Domain {
        /// The declared category.
        category: crate::refusal::RefusalCategory,
        /// The typed refusal.
        refusal: Box<crate::refusal::Refusal>,
    },
    /// The transition was refused by the decision-commit path.
    #[error(transparent)]
    Decision(DecisionRefusal<X>),
}

impl<X> ActionRefusal<X> {
    /// Stable machine-readable code of the refusal.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Command(rejection) => rejection.code(),
            Self::MissingScope { .. } => "action.missing_scope",
            Self::UnsupportedEffect { .. } => "action.unsupported_effect",
            Self::UncheckedWriter { .. } => "core.txn.unchecked_writer",
            Self::PrincipalInputUnavailable { .. } => "decision.principal_input_unavailable",
            Self::InvalidInput { .. } => "action.invalid_input",
            Self::DerivationFailed { .. } => "action.derivation_failed",
            Self::InputBoundExceeded { .. } => "action.input_bound_exceeded",
            Self::ExpressionBudgetExceeded { .. } => "action.expression_budget_exceeded",
            Self::SliceUnavailable { .. } => "action.slice_unavailable",
            Self::AggregateBoundExceeded { .. } => "action.aggregate_bound_exceeded",
            Self::AggregateBytesExceeded { .. } => "action.aggregate_bytes_exceeded",
            Self::AggregateUnavailable { .. } => "action.aggregate_unavailable",
            Self::SliceObjectMissing { .. } => "action.slice_object_missing",
            Self::ParameterRefused { error, .. } => error.code(),
            Self::StalePreconditionRead { .. } => "action.precondition_stale_read",
            Self::StaleAggregateRead { .. } => "action.aggregate_stale_read",
            Self::PreconditionFailed { .. } => "action.precondition_failed",
            Self::PreconditionEvaluationError { .. } => "action.precondition_evaluation_error",
            Self::TargetNotFound => "action.target_not_found",
            Self::PermissionDenied { .. } => "action.permission_denied",
            Self::ApprovedIntentChanged => "action.approved_intent_changed",
            Self::KindMismatch { .. } => "artifact_set.action.effect_kind_mismatch",
            Self::IdempotencyConflict { .. } => "action.idempotency_conflict",
            Self::WriteModeFailed { .. } => "action.write_mode_failed",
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

/// A call that passed every check up to the transition.
pub(super) struct Pending<'fuel> {
    pub(super) effective_input: JsonObject,
    /// The turn's one tank, borrowed: a retried attempt keeps what it spent.
    pub(super) remaining_fuel: &'fuel mut norn_expr::TurnFuel,
    pub(super) target: FactKey,
    pub(super) slice: FactSlice,
    pub(super) reference_only: bool,
    pub(super) link_reads: Vec<LinkReadExpectation>,
    pub(super) predicate_reads: Vec<PredicateReadExpectation>,
    pub(super) precondition_reads: BTreeSet<FactKey>,
    pub(super) record_key: FactKey,
    pub(super) recorded: FactState,
    pub(super) record: ActionCallRecord,
    pub(super) series_candidate: Option<SeriesCandidate>,
    pub(super) decision_links: Vec<norn_ir::LinkChange>,
    /// RECEIPT-EFFECT-1: the receipt delivery this commit consumes.
    pub(super) receipt: Option<crate::result_reconciliation::Acceptance>,
    pub(super) creator_stamp: Option<crate::creator_stamp::CreatorStamp>,
}

/// Per-decision limits and, when present, the shared aggregate turn meter and
/// the slot [`super::prepare_action_intent`] captures the prepared digest in.
pub(super) struct EnvelopePolicy<'a> {
    pub(super) limits: &'a EnvelopeLimits,
    pub(super) meter: Option<&'a mut TurnEnvelopeMeter>,
    pub(super) capture: Option<&'a mut Option<super::approval::PreparedIntent>>,
}
