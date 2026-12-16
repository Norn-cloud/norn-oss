#![doc = " Shared type catalog, ledger fact events, turn metadata, and decision refusal"]
#![doc = " types used by the v2 action-commit pipeline and naming-series allocator."]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use norn_checker::entity_model::{EntityContext, EntityModel};
use norn_checker::property_codec::{self, PropertyCodecError};
use norn_checker::{EffectiveKind, EffectiveObjectType, EffectiveProperty, effective_object_types};
use norn_ir::{
    DataQualityOutcome, InterfaceDef, InvariantId, InvariantOwner, JsonValue, ObjectTypeDef,
    ObjectTypeExtension, ObjectTypeName, PropertyId, PropertyKind, PropertyTypeDef, RuntimeValue,
    RuntimeValueError, TransitionId, lifecycle_codes,
};
use serde::{Deserialize, Serialize};

use crate::cell_host::{CommitError, Consumed, FactKey, FactVersion, JsonObject};
use crate::effect::{Command, Effect, Timer};
use crate::observations::{LogicalTime, World};

pub(crate) fn widen_effect<C: From<JsonObject>, T: From<JsonObject>>(
    effect: Effect<JsonObject, JsonObject>,
) -> Effect<C, T> {
    match effect {
        Effect::Perform(command) => Effect::Perform(Command {
            id: command.id,
            generation: command.generation,
            idempotency_key: command.idempotency_key,
            freshness: command.freshness,
            deadline: command.deadline,
            payload: command.payload.into(),
        }),
        Effect::Schedule(timer) => Effect::Schedule(Timer {
            id: timer.id,
            due: timer.due,
            payload: timer.payload.into(),
        }),
        Effect::CancelTimer(id) => Effect::CancelTimer(id),
    }
}

mod object_index;

use object_index::ObjectTypeIndex;

#[doc = " The object types a cell knows, for resolving effective lifecycles,"]
#[doc = " owned collections, naming series, and property metadata along `extends`."]
#[derive(Debug, Clone, Default)]
pub struct TypeCatalog<'a> {
    pub(crate) law_artifacts: &'a [norn_ir::ArtifactEnvelope],
    pub(crate) setting_artifacts: &'a [norn_ir::ArtifactEnvelope],
    types: ObjectTypeIndex<'a>,
    interfaces: BTreeMap<&'a str, &'a InterfaceDef>,
    extensions: Vec<&'a ObjectTypeExtension>,
    property_types: &'a [PropertyTypeDef],
    work: Arc<DefinitionWork>,
}

#[doc = " Cached effective-model work derived once from object, interface, extension,"]
#[doc = " and property-type definitions."]
#[derive(Debug, Default)]
pub struct DefinitionWork {
    effective_model: OnceLock<Result<EffectiveModel, norn_checker::EffectiveViewRefused>>,
}

#[derive(Debug, Clone, Default)]
struct EffectiveModel {
    object_types: BTreeMap<ObjectTypeName, EffectiveObjectType>,
}

impl<'a> TypeCatalog<'a> {
    #[doc = " A catalog over `types` (an admitted artifact set's object types)."]
    #[must_use]
    pub fn new(types: impl IntoIterator<Item = &'a ObjectTypeDef>) -> Self {
        Self {
            types: ObjectTypeIndex::Built(
                types
                    .into_iter()
                    .map(|object_type| (object_type.name.as_str(), object_type))
                    .collect(),
            ),
            law_artifacts: &[],
            setting_artifacts: &[],
            interfaces: BTreeMap::new(),
            extensions: Vec::new(),
            property_types: &[],
            work: Arc::default(),
        }
    }

    #[doc = " Reuse an immutable object type index whose keys are the definitions' names."]
    #[must_use]
    pub fn from_indexed_types(types: &'a BTreeMap<String, ObjectTypeDef>) -> Self {
        Self {
            types: ObjectTypeIndex::Borrowed(types),
            ..Self::default()
        }
    }

    #[doc = " Share derived definition work across catalogs over identical definitions."]
    #[must_use]
    pub fn definition_work(&self) -> Arc<DefinitionWork> {
        Arc::clone(&self.work)
    }

    #[doc = " Reuse derived definition work from an identical catalog."]
    #[must_use]
    pub fn with_definition_work(mut self, work: Arc<DefinitionWork>) -> Self {
        self.work = work;
        self
    }

    #[doc = " Bind retained law artifacts for governing-law digest verification."]
    #[must_use]
    pub fn with_governing_laws(mut self, artifacts: &'a [norn_ir::ArtifactEnvelope]) -> Self {
        self.law_artifacts = artifacts;
        self
    }

    #[doc = " Bind retained setting artifacts read by governing laws."]
    #[must_use]
    pub fn with_settings(mut self, artifacts: &'a [norn_ir::ArtifactEnvelope]) -> Self {
        self.setting_artifacts = artifacts;
        self
    }

    #[doc = " Attach admitted interfaces implemented by object types in this catalog."]
    #[must_use]
    pub fn with_interfaces(
        mut self,
        interfaces: impl IntoIterator<Item = &'a InterfaceDef>,
    ) -> Self {
        self.interfaces.extend(
            interfaces
                .into_iter()
                .map(|interface| (interface.name.as_str(), interface)),
        );
        self.work = Arc::default();
        self
    }

    #[doc = " Attach admitted object-type extensions."]
    #[must_use]
    pub fn with_extensions(
        mut self,
        extensions: impl IntoIterator<Item = &'a ObjectTypeExtension>,
    ) -> Self {
        self.extensions.extend(extensions);
        self.work = Arc::default();
        self
    }

    #[doc = " Attach admitted shared property-type definitions."]
    #[must_use]
    pub fn with_property_types(mut self, property_types: &'a [PropertyTypeDef]) -> Self {
        self.property_types = property_types;
        self.work = Arc::default();
        self
    }

    pub(crate) fn effective_type(
        &self,
        object_type: &ObjectTypeName,
    ) -> Option<&EffectiveObjectType> {
        self.effective_model().ok()?.object_types.get(object_type)
    }

    fn effective_model(&self) -> Result<&EffectiveModel, norn_checker::EffectiveViewRefused> {
        self.work
            .effective_model
            .get_or_init(|| self.derive_effective_model())
            .as_ref()
            .map_err(|refusal| *refusal)
    }

    fn derive_effective_model(&self) -> Result<EffectiveModel, norn_checker::EffectiveViewRefused> {
        let object_types: Vec<_> = self.types.values().cloned().collect();
        let interfaces: Vec<_> = self
            .interfaces
            .values()
            .map(|interface| (**interface).clone())
            .collect();
        let extensions: Vec<_> = self
            .extensions
            .iter()
            .map(|extension| (**extension).clone())
            .collect();
        let property_types = self.property_types.to_vec();
        let registry = BTreeSet::new();
        let model = EntityModel {
            interfaces: &interfaces,
            object_types: &object_types,
            extensions: &extensions,
        };
        let context = EntityContext {
            catalog: &property_types,
            registry: &registry,
            base: EntityModel::EMPTY,
            tenant: None,
        };
        let mut effective_model = EffectiveModel::default();
        for (_, (object_type, _links)) in effective_object_types(&model, &context)? {
            effective_model
                .object_types
                .insert(object_type.name.clone(), object_type);
        }
        Ok(effective_model)
    }

    #[doc = " `object_type` and then its supertypes, nearest first."]
    pub(crate) fn ancestry(&self, object_type: &ObjectTypeName) -> Vec<&'a ObjectTypeDef> {
        let mut chain = Vec::new();
        let mut next = self.types.get(object_type.as_str());
        while let Some(current) = next {
            if chain.len() >= self.types.len() {
                break;
            }
            chain.push(current);
            next = current
                .extends
                .as_ref()
                .and_then(|parent| self.types.get(parent.as_str()));
        }
        chain
    }

    #[doc = " Whether `object_type` is declared in this catalog."]
    #[must_use]
    pub fn contains(&self, object_type: &ObjectTypeName) -> bool {
        self.types.get(object_type.as_str()).is_some()
    }

    #[doc = " `object_type` and then its supertypes, nearest first (empty when unknown)."]
    #[must_use]
    pub fn lineage(&self, object_type: &ObjectTypeName) -> Vec<ObjectTypeName> {
        self.ancestry(object_type)
            .into_iter()
            .map(|def| def.name.clone())
            .collect()
    }

    #[doc = " Effective owned collections declared by `object_type` or an ancestor."]
    pub(crate) fn owned_collections(
        &self,
        object_type: &ObjectTypeName,
    ) -> Vec<&'a norn_ir::OwnedChildCollection> {
        let mut seen = BTreeSet::new();
        self.ancestry(object_type)
            .into_iter()
            .flat_map(|definition| &definition.owned_collections)
            .filter(|collection| seen.insert(collection.id.as_str().to_owned()))
            .collect()
    }

    #[doc = " Materialize declared defaults and canonicalize submitted values for `object_type`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`EffectiveValuesError`] when a value fails codec, default, or bound checks."]
    pub fn effective_object_values(
        &self,
        object_type: &ObjectTypeName,
        submitted: &JsonObject,
    ) -> Result<JsonObject, EffectiveValuesError> {
        let mut values = submitted.clone();
        let Some(effective) = self.effective_model()?.object_types.get(object_type) else {
            return Ok(values);
        };
        let value_limits = norn_ir::ResourceLimitProfile::norn_limits_v1().value_limits();
        for property in &effective.properties {
            if property.is_computed() {
                continue;
            }
            let name = property.id.as_str();
            let value = match submitted.get(name) {
                Some(value) => value.clone(),
                None => property
                    .default()
                    .map(|default| property.runtime_default_literal(&default.0))
                    .transpose()?
                    .unwrap_or(RuntimeValue::Null),
            };
            let kind = effective_property_kind(property);
            let encoded = property_codec::encode(kind, &value)
                .map_err(|error| property_codec_error(name, error))?;
            let value = property_codec::decode(kind, &encoded)
                .map_err(|error| property_codec_error(name, error))?;
            let value = property.canonical_runtime_value(&value);
            property
                .check_value_bounds(&value, &value_limits)
                .map_err(|error| EffectiveValuesError::ValueBound {
                    property: name.to_owned(),
                    reason: error.to_string(),
                })?;
            values.insert(name.to_owned(), value);
        }
        Ok(values)
    }

    #[doc = " Whether `object_type` is the child type of any declared owned collection."]
    pub(crate) fn is_owned_child_type(&self, object_type: &ObjectTypeName) -> bool {
        self.types.values().any(|parent| {
            parent.owned_collections.iter().any(|collection| {
                self.ancestry(object_type)
                    .iter()
                    .any(|ancestor| ancestor.name == collection.child_type)
            })
        })
    }
}

#[doc = " The turn a decision or action commits in."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionTurn {
    #[doc = " Stable identity of the turn."]
    pub id: String,
    #[doc = " The host's logical time for the turn; timer delays count from it."]
    pub now: LogicalTime,
    #[doc = " The world the turn runs in."]
    pub world: World,
    #[doc = " The delivery that triggered the turn, consumed by the commit."]
    pub consumes: Option<Consumed>,
}

#[doc = " One ledger event of a committed decision or action."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FactEvent {
    #[doc = " An action committed an outbound command in the same transaction."]
    CommandEnqueued {
        #[doc = " The command identity."]
        command_id: String,
        #[doc = " The initial generation."]
        generation: u64,
        #[doc = " The external idempotency key."]
        idempotency_key: String,
        #[doc = " The action-call fact key that caused this command."]
        action_call: String,
        #[doc = " The immutable command request."]
        payload: JsonObject,
    },
    #[doc = " A create-only action allocated a business identifier and committed its"]
    #[doc = " counter in the same transaction as the object and action receipt."]
    NamingSeriesAllocated {
        #[doc = " The newly created business object."]
        key: FactKey,
        #[doc = " The internal counter fact changed by the allocation."]
        counter: FactKey,
        #[doc = " The declared naming pattern."]
        pattern: String,
        #[doc = " The IANA timezone used to resolve date tokens."]
        timezone: String,
        #[doc = " The pinned logical clock sample used for date tokens."]
        epoch_millis: u64,
        #[doc = " The timezone database release used for this allocation."]
        tzdb_version: String,
        #[doc = " The declared scope tuple and its committed values."]
        scope: BTreeMap<PropertyId, String>,
        #[doc = " The reset bucket (empty, `YYYY`, `YYYY-MM`, or `YYYY-MM-DD`)."]
        period: String,
        #[doc = " The number rendered into the generated key."]
        value: u64,
        #[doc = " The declared reset policy."]
        reset_policy: norn_ir::NamingResetPolicy,
        #[doc = " The declared collision behavior."]
        gap_policy: norn_ir::NamingGapPolicy,
    },
    #[doc = " An imported naming-series counter was installed atomically."]
    NamingSeriesCounterSeeded {
        #[doc = " The internal counter fact written."]
        counter: FactKey,
        #[doc = " The declared entity type."]
        object_type: ObjectTypeName,
        #[doc = " The declared key name."]
        key_name: String,
        #[doc = " The declared scope values."]
        scope: RuntimeValue,
        #[doc = " The reset bucket."]
        period: String,
        #[doc = " The last number imported."]
        current: u64,
    },
    #[doc = " The object was created with these values (defaults applied)."]
    Created {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " Its values."]
        values: JsonObject,
    },
    #[doc = " One property was set."]
    Set {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The property."]
        property: PropertyId,
        #[doc = " Its new value."]
        value: JsonValue,
    },
    #[doc = " One deterministic aggregate event for a net change to an existing object."]
    Modified {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The version before the commit."]
        before_version: FactVersion,
        #[doc = " The version after the commit."]
        after_version: FactVersion,
        #[doc = " The complete stored values before the commit."]
        before: JsonObject,
        #[doc = " The complete stored values after the commit."]
        after: JsonObject,
        #[doc = " Sorted property ids whose values differ between `before` and `after`."]
        changed_properties: Vec<PropertyId>,
    },
    #[doc = " The object was deleted."]
    Deleted {
        #[doc = " The object."]
        key: FactKey,
    },
    #[doc = " A declared lifecycle transition fired."]
    Transitioned {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The lifecycle property."]
        lifecycle: PropertyId,
        #[doc = " The declared transition."]
        transition: TransitionId,
        #[doc = " The state it left."]
        from: String,
        #[doc = " The state it entered."]
        to: String,
    },
    #[doc = " A command-side mutation was refused by a declared invariant."]
    InvariantRefused {
        #[doc = " The object whose attempted final value failed."]
        key: FactKey,
        #[doc = " The declaration that owns the invariant identity."]
        owner: InvariantOwner,
        #[doc = " The invariant id within `owner`."]
        id: InvariantId,
        #[doc = " The human-readable invariant message."]
        message: String,
        #[doc = " Why the invariant did not evaluate to true."]
        outcome: DataQualityOutcome,
        #[doc = " Stable identity of the attempted turn or action call."]
        attempt_id: String,
    },
}

#[doc = " Why a commit or decision result was refused. Nothing was committed."]
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DecisionRefusal<X> {
    #[doc = " ID-STABLE-1: a deleted identity needs explicit governed restoration."]
    #[error("{message}", message = norn_checker::IDENTITY_REUSE_MESSAGE)]
    IdentityReuse,
    #[doc = " A visible link mutation would disclose classified decision inputs."]
    #[error("link mutation requires unclassified decision inputs")]
    ClassifiedLinkMutation,
    #[doc = " ID-UNIQUE-1: commit refused a normalized business-key collision."]
    #[error("{code}: normalized key {owner}/{key} collides", code = norn_checker::IDENTITY_COLLISION)]
    IdentityCollision {
        #[doc = " Declaring key root, without object identities or key values."]
        owner: String,
        #[doc = " Declared key name."]
        key: String,
    },
    #[doc = " Complete atomic closure includes foreign or unknown ownership."]
    #[error("core.txn.atomic_boundary: dependency {key} is outside the local profile")]
    AtomicBoundary {
        #[doc = " Non-local or unresolved dependency."]
        key: FactKey,
    },
    #[doc = " A consumed delivery has foreign or unresolved ownership."]
    #[error("core.txn.atomic_boundary: consumed delivery {consumed} is outside the local profile")]
    AtomicDeliveryBoundary {
        #[doc = " Complete local delivery identity."]
        consumed: Consumed,
    },
    #[doc = " The turn targets a historical, read-only world."]
    #[error("the turn targets a historical, read-only world; nothing can be committed there")]
    ReadOnlyWorld,
    #[doc = " A non-main world emitted commands."]
    #[error("only the main world may perform; this fork emitted {count} command(s)")]
    PerformOutsideMain {
        #[doc = " How many commands."]
        count: usize,
    },
    #[doc = " The decision exceeded a per-decision envelope count cap."]
    #[error("decision emitted {actual} {kind}, limit is {limit}")]
    EnvelopeExceeded {
        #[doc = " Which cap."]
        kind: crate::decider::EnvelopeKind,
        #[doc = " The cap."]
        limit: u32,
        #[doc = " What the decision emitted."]
        actual: usize,
    },
    #[doc = " A commit contained an identifier longer than its admitted byte limit."]
    #[error("{field} is {actual_bytes} bytes; the limit is {max_bytes} bytes")]
    IdentifierTooLong {
        #[doc = " The identifier kind."]
        field: &'static str,
        #[doc = " Actual UTF-8 byte length."]
        actual_bytes: usize,
        #[doc = " Maximum UTF-8 byte length."]
        max_bytes: usize,
    },
    #[doc = " Successful commits in this turn would exceed an aggregate envelope cap."]
    #[error("turn would emit {actual} {kind}, limit is {limit}")]
    TurnEnvelopeExceeded {
        #[doc = " Which cap."]
        kind: crate::decider::EnvelopeKind,
        #[doc = " The aggregate cap."]
        limit: u64,
        #[doc = " The aggregate count if this commit were accepted."]
        actual: u64,
    },
    #[doc = " A change names an object type the cell does not know."]
    #[error("object type {object_type} is not declared in this cell")]
    UnknownType {
        #[doc = " The type."]
        object_type: String,
    },
    #[doc = " `set`, `delete`, or `transition` of an absent object."]
    #[error("{key} does not exist")]
    ObjectMissing {
        #[doc = " The object."]
        key: FactKey,
    },
    #[doc = " `create` of an existing object."]
    #[error("{key} already exists")]
    ObjectExists {
        #[doc = " The object."]
        key: FactKey,
    },
    #[doc = " `set` of a lifecycle property."]
    #[error(
        "{key}: {property} is a lifecycle property and changes only through a declared transition"
    )]
    LifecyclePropertySet {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The property."]
        property: String,
    },
    #[doc = " A property write to an object in a declared immutable lifecycle state."]
    #[error("{key} is in immutable {lifecycle} state {state}; property writes are refused")]
    ImmutableStateWrite {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The lifecycle property."]
        lifecycle: String,
        #[doc = " The immutable state."]
        state: String,
    },
    #[doc = " The decision output was structurally invalid."]
    #[error("invalid decision output: {reason}")]
    InvalidOutput {
        #[doc = " What was wrong."]
        reason: String,
    },
    #[doc = " Optimistic concurrency conflict at commit."]
    #[error("{key} changed before commit (expected {expected}, current {current})")]
    Stale {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " Expected version."]
        expected: FactVersion,
        #[doc = " Current version."]
        current: FactVersion,
    },
    #[doc = " A consumed delivery was no longer pending."]
    #[error("delivery {consumed} is no longer pending")]
    NotPending {
        #[doc = " The delivery."]
        consumed: Consumed,
    },
    #[doc = " Accounting posting admission failed."]
    #[error("{key}: {}", reason.code())]
    AccountingPosting {
        #[doc = " The leg record."]
        key: FactKey,
        #[doc = " Accounting error."]
        reason: norn_ir::posting::AccountingError,
    },
    #[doc = " A declared invariant was violated."]
    #[error("{key}: invariant {} on {:?} was refused: {message}", id.as_str(), owner)]
    InvariantViolation {
        #[doc = " The object."]
        key: Box<FactKey>,
        #[doc = " Owning declaration."]
        owner: InvariantOwner,
        #[doc = " Canonical digest of the owning declaration."]
        version: String,
        #[doc = " Invariant id."]
        id: InvariantId,
        #[doc = " Human-readable message."]
        message: String,
        #[doc = " Outcome."]
        outcome: Box<DataQualityOutcome>,
    },
    #[doc = " Runtime invariant evaluation exceeded the commit fuel budget."]
    #[error("invariant evaluation for {key} exceeded the {limit}-unit commit budget")]
    InvariantBudgetExceeded {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The fuel ceiling."]
        limit: u64,
    },
    #[doc = " Traversal exceeded the commit traversal cap."]
    #[error("commit traversal at {key} exceeded limit: {reason}")]
    TraversalLimitExceeded {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The reason."]
        reason: String,
    },
    #[doc = " A version or sequence counter overflowed."]
    #[error("fact version or ledger sequence overflow")]
    Overflow,
    #[doc = " The host failed; nothing was committed."]
    #[error("cell host failure")]
    Host(#[source] X),
}

impl<X> DecisionRefusal<X> {
    #[doc = " Stable machine-readable code of the refusal."]
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::AtomicBoundary { .. } | Self::AtomicDeliveryBoundary { .. } => {
                norn_checker::execution_profile::ATOMIC_BOUNDARY_CODE
            }
            Self::ReadOnlyWorld => "decision.read_only_world",
            Self::PerformOutsideMain { .. } => "decision.perform_outside_main",
            Self::EnvelopeExceeded { .. } => "decision.envelope_exceeded",
            Self::IdentifierTooLong { .. } => "commit.identifier_too_long",
            Self::TurnEnvelopeExceeded { .. } => "decision.turn_envelope_exceeded",
            Self::UnknownType { .. } => "decision.unknown_type",
            Self::ObjectMissing { .. } => "decision.object_missing",
            Self::ObjectExists { .. } => "decision.object_exists",
            Self::ClassifiedLinkMutation => "commit.classified_link_mutation",
            Self::IdentityReuse => norn_checker::IDENTITY_REUSE,
            Self::IdentityCollision { .. } => norn_checker::IDENTITY_COLLISION,
            Self::LifecyclePropertySet { .. } => lifecycle_codes::DIRECT_WRITE,
            Self::ImmutableStateWrite { .. } => lifecycle_codes::IMMUTABLE_STATE_WRITE,
            Self::InvalidOutput { .. } => "decision.invalid_output",
            Self::Stale { .. } => "decision.stale_state",
            Self::NotPending { .. } => "decision.not_pending",
            Self::AccountingPosting { reason, .. } => reason.code(),
            Self::InvariantViolation { .. } => "decision.invariant_violation",
            Self::InvariantBudgetExceeded { .. } => "decision.invariant_budget_exceeded",
            Self::TraversalLimitExceeded { .. } => "commit.traversal_limit_exceeded",
            Self::Overflow => "decision.overflow",
            Self::Host(_) => "decision.host",
        }
    }

    #[doc = " Stored object referenced by a diagnostic, when this variant binds one."]
    #[must_use]
    pub fn diagnostic_subject(&self) -> Option<&FactKey> {
        match self {
            Self::ObjectMissing { key }
            | Self::ObjectExists { key }
            | Self::LifecyclePropertySet { key, .. }
            | Self::ImmutableStateWrite { key, .. }
            | Self::Stale { key, .. }
            | Self::AccountingPosting { key, .. }
            | Self::InvariantBudgetExceeded { key, .. }
            | Self::TraversalLimitExceeded { key, .. }
            | Self::AtomicBoundary { key } => Some(key),
            Self::InvariantViolation { key, .. } => Some(key.as_ref()),
            Self::ClassifiedLinkMutation
            | Self::IdentityReuse
            | Self::IdentityCollision { .. }
            | Self::AtomicDeliveryBoundary { .. }
            | Self::ReadOnlyWorld
            | Self::PerformOutsideMain { .. }
            | Self::EnvelopeExceeded { .. }
            | Self::IdentifierTooLong { .. }
            | Self::TurnEnvelopeExceeded { .. }
            | Self::UnknownType { .. }
            | Self::InvalidOutput { .. }
            | Self::NotPending { .. }
            | Self::Overflow
            | Self::Host(_) => None,
        }
    }

    pub(crate) fn from_commit(error: CommitError<X>) -> Self {
        match error {
            CommitError::ClassifiedLinkMutation => Self::ClassifiedLinkMutation,
            CommitError::IdentityReuse => Self::IdentityReuse,
            CommitError::AtomicBoundary { key } => Self::AtomicBoundary { key },
            CommitError::AtomicDeliveryBoundary { consumed } => {
                Self::AtomicDeliveryBoundary { consumed }
            }
            CommitError::IdentityCollision { owner, key, .. } => {
                Self::IdentityCollision { owner, key }
            }
            CommitError::DuplicateKey { key } => Self::InvalidOutput {
                reason: format!("{key} appears twice in one commit"),
            },
            CommitError::OwnedRowsProtected { key } => Self::InvalidOutput {
                reason: format!("{key} belongs to a protected owned-row transaction"),
            },
            CommitError::IdentifierTooLong {
                field,
                actual_bytes,
                max_bytes,
            } => Self::IdentifierTooLong {
                field,
                actual_bytes,
                max_bytes,
            },
            CommitError::ImmutableObject { key } => Self::InvalidOutput {
                reason: format!("{key} is immutable"),
            },
            CommitError::NotPending { consumed } | CommitError::ReceiptNotAccepted { consumed } => {
                Self::NotPending { consumed }
            }
            CommitError::Conflict {
                key,
                expected,
                current,
            } => Self::Stale {
                key,
                expected,
                current,
            },
            read_set @ (CommitError::DuplicateLink { .. }
            | CommitError::LinkConflict { .. }
            | CommitError::LinkReadConflict { .. }
            | CommitError::UnsupportedLinkRead { .. }
            | CommitError::DuplicateLinkRead { .. }
            | CommitError::LinkReadTooLarge { .. }
            | CommitError::InvalidLinkRead { .. }
            | CommitError::PredicateReadConflict { .. }
            | CommitError::UnsupportedPredicateRead { .. }
            | CommitError::InvalidPredicateRead { .. }
            | CommitError::DanglingLink { .. }
            | CommitError::LinkTarget { .. }
            | CommitError::LinkCardinality { .. }
            | CommitError::LinkRequired { .. }) => Self::InvalidOutput {
                reason: read_set.to_string(),
            },
            CommitError::TypeMismatch { key, concrete } => Self::InvalidOutput {
                reason: format!("{key} is live as {}", concrete.as_str()),
            },
            CommitError::AccountingPosting { key, reason } => {
                Self::AccountingPosting { key, reason }
            }
            CommitError::InvariantViolation {
                key,
                owner,
                version,
                id,
                message,
                outcome,
            } => Self::InvariantViolation {
                key,
                owner,
                version,
                id,
                message,
                outcome,
            },
            CommitError::InvariantBudgetExceeded { key, limit } => {
                Self::InvariantBudgetExceeded { key, limit }
            }
            CommitError::TraversalLimitExceeded { key, reason } => {
                Self::TraversalLimitExceeded { key, reason }
            }
            CommitError::EffectiveValues { key, reason } => Self::InvalidOutput {
                reason: format!("{key}: {reason}"),
            },
            CommitError::InvariantModel { key, interface } => Self::InvalidOutput {
                reason: format!("{key}: invariant model is missing interface {interface}"),
            },
            CommitError::ObservationAuthorization => Self::InvalidOutput {
                reason: "observation authorization did not match its prepared commit".to_owned(),
            },
            CommitError::EventLimitExceeded { limit, actual } => Self::EnvelopeExceeded {
                kind: crate::decider::EnvelopeKind::Events,
                limit,
                actual,
            },
            CommitError::Overflow => Self::Overflow,
            CommitError::Host(error) => Self::Host(error),
        }
    }
}

#[doc = " Failure materializing effective object values against a [`TypeCatalog`]."]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EffectiveValuesError {
    #[doc = " A retained property uses semantics the value checker cannot evaluate."]
    #[error("unsupported effective property `{property}`: {feature}")]
    Unsupported {
        #[doc = " The effective property."]
        property: String,
        #[doc = " The unsupported retained declaration feature."]
        feature: String,
    },
    #[doc = " A submitted value or declared default is not an exact runtime value."]
    #[error(transparent)]
    Runtime(#[from] RuntimeValueError),
    #[doc = " A submitted value or declared default does not match its effective property's scalar encoding."]
    #[error("effective property `{property}` expects {expected}")]
    ValueType {
        #[doc = " The effective property."]
        property: String,
        #[doc = " The expected scalar encoding."]
        expected: &'static str,
    },
    #[doc = " A submitted value or declared default exceeds its effective string or collection bound."]
    #[error("effective property `{property}` exceeds bound: {reason}")]
    ValueBound {
        #[doc = " The effective property."]
        property: String,
        #[doc = " Why the bound was exceeded."]
        reason: String,
    },
    #[doc = " The catalog has no effective view."]
    #[error(transparent)]
    ViewRefused(#[from] norn_checker::EffectiveViewRefused),
}

fn effective_property_kind(property: &EffectiveProperty) -> PropertyKind {
    match &property.kind {
        EffectiveKind::Base(property_type) => property_type.kind(),
        EffectiveKind::Registry(_) | EffectiveKind::Unresolved => PropertyKind::Ref,
    }
}

fn property_codec_error(property: &str, error: PropertyCodecError) -> EffectiveValuesError {
    match error {
        PropertyCodecError::Runtime(error) => EffectiveValuesError::Runtime(error),
        PropertyCodecError::ValueType(expected) => EffectiveValuesError::ValueType {
            property: property.to_owned(),
            expected,
        },
        PropertyCodecError::Corrupt => {
            EffectiveValuesError::Runtime(RuntimeValueError::InvalidJson {
                message: format!(
                    "effective property {property:?} did not round-trip through storage"
                ),
            })
        }
    }
}
