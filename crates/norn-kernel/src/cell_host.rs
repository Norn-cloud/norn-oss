use std::fmt;

use norn_ir::posting::AccountingError;
use norn_ir::{DataQualityOutcome, InvariantId, InvariantOwner};
use serde::{Deserialize, Serialize};

pub use norn_ir::v2::{DerivedAggregate, ReversalSpec};
pub use norn_ir::{
    ArtifactEnvelope, ConsumptionMode, InterfaceDef, Link, LinkCardinality, LinkId, Multiplicity,
    ObjectTypeDef, ObjectTypeName, PropertyTypeDef, ResourceStatus,
};

pub type JsonObject = norn_ir::RuntimeObject;

pub type JsonValue = norn_ir::RuntimeValue;

pub use crate::cell_host_proofs::{OwnedRowsCommitProof, QuantityFenceMode};
pub use crate::commit::CommitModel;
use crate::effect::{CommandId, Effect, Generation, Timer, TimerId};
use crate::observations::LogicalTime;
pub use crate::predicate_read::{
    PredicateActionRead, PredicateObject, PredicateQuery, PredicateReadExpectation,
    PredicateReadMember,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FactKey {
    pub object_type: ObjectTypeName,
    pub key: String,
}

impl FactKey {
    #[must_use]
    pub fn new(object_type: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            object_type: ObjectTypeName(object_type.into()),
            key: key.into(),
        }
    }
}

impl fmt::Display for FactKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.object_type.as_str(), self.key)
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct FactVersion(pub u64);

impl FactVersion {
    pub const ABSENT: Self = Self(0);

    #[must_use]
    pub const fn has_committed_deletion(self, live: bool) -> bool {
        crate::version_check::has_committed_deletion(self.0, live)
    }

    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match crate::version_check::checked_next_version(self.0) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

const _: () = {
    const PENULTIMATE: u64 = u64::MAX - 1;
    assert!(matches!(
        FactVersion::ABSENT.checked_next(),
        Some(FactVersion(1))
    ));
    assert!(matches!(
        FactVersion(1).checked_next(),
        Some(FactVersion(2))
    ));
    assert!(matches!(
        FactVersion(u64::MAX - 2).checked_next(),
        Some(FactVersion(PENULTIMATE))
    ));
    assert!(matches!(
        FactVersion(u64::MAX - 1).checked_next(),
        Some(FactVersion(u64::MAX))
    ));
    assert!(FactVersion(u64::MAX).checked_next().is_none());
};

impl fmt::Display for FactVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactState {
    pub version: FactVersion,
    pub values: Option<JsonObject>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundedFact {
    pub concrete_type: Option<ObjectTypeName>,
    pub state: FactState,
}

impl FactState {
    #[must_use]
    pub const fn exists(&self) -> bool {
        self.values.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactExpectation {
    pub key: FactKey,
    pub expected: FactVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkReadTarget {
    pub key: LinkKey,
    pub version: FactVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkReadExpectation {
    pub source: FactKey,
    pub link: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<ObjectTypeName>,
    pub targets: Vec<LinkReadTarget>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FactMutation {
    Put { values: JsonObject },
    Delete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactWrite {
    pub key: FactKey,
    pub expected: FactVersion,
    pub mutation: FactMutation,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkKey {
    pub source: FactKey,
    pub link: String,
    pub target: FactKey,
}

impl LinkKey {
    #[must_use]
    pub fn new(source: FactKey, link: impl Into<String>, target: FactKey) -> Self {
        Self {
            source,
            link: link.into(),
            target,
        }
    }
}

impl fmt::Display for LinkKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -{}-> {}", self.source, self.link, self.target)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkState {
    pub version: FactVersion,
    pub values: Option<JsonObject>,
}

impl LinkState {
    #[must_use]
    pub const fn exists(&self) -> bool {
        self.values.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LinkMutation {
    Add { values: JsonObject },
    Remove,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkWrite {
    pub key: LinkKey,
    pub expected: FactVersion,
    pub mutation: LinkMutation,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ObservationId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provenance {
    pub source: String,
    pub source_id: String,
    pub observed_at: LogicalTime,
    pub mapping_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observed<I> {
    pub id: ObservationId,
    pub provenance: Provenance,
    pub input: I,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Performed<I> {
    pub command: CommandId,
    pub generation: Generation,
    pub input: I,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Consumed {
    Timer {
        id: TimerId,
        incarnation: LedgerSeq,
    },
    Result {
        command: CommandId,
        generation: Generation,
    },
    Observation {
        id: ObservationId,
    },
}

impl fmt::Display for Consumed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timer { id, incarnation } => {
                write!(f, "timer {} scheduled at {}", id.0, incarnation.0)
            }
            Self::Result {
                command,
                generation,
            } => write!(f, "result of {} generation {}", command.0, generation.0),
            Self::Observation { id } => write!(f, "observation {}", id.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DueTimer<T> {
    pub timer: Timer<T>,
    pub incarnation: LedgerSeq,
}

impl<T> DueTimer<T> {
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Timer {
            id: self.timer.id.clone(),
            incarnation: self.incarnation,
        }
    }
}

impl<I> Performed<I> {
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Result {
            command: self.command.clone(),
            generation: self.generation,
        }
    }
}

impl<I> Observed<I> {
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Observation {
            id: self.id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellCommit<E, C, T> {
    pub consumes: Option<Consumed>,
    pub reads: Vec<FactExpectation>,
    pub writes: Vec<FactWrite>,
    pub events: Vec<E>,
    pub effects: Vec<Effect<C, T>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LinkWrite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_reads: Vec<LinkReadExpectation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub predicate_reads: Vec<PredicateReadExpectation>,
}

impl<E, C, T> CellCommit<E, C, T> {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            consumes: None,
            reads: Vec::new(),
            writes: Vec::new(),
            events: Vec::new(),
            effects: Vec::new(),
            links: Vec::new(),
            link_reads: Vec::new(),
            predicate_reads: Vec::new(),
        }
    }

    #[must_use]
    pub fn consuming(mut self, consumed: Consumed) -> Self {
        self.consumes = Some(consumed);
        self
    }
}

impl<E, C, T> Default for CellCommit<E, C, T> {
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct LedgerSeq(pub u64);

impl LedgerSeq {
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrittenVersion {
    pub key: FactKey,
    pub version: FactVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitReceipt {
    pub seq: LedgerSeq,
    pub written: Vec<WrittenVersion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<WrittenLinkVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrittenLinkVersion {
    pub key: LinkKey,
    pub version: FactVersion,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitVersions {
    pub written: Vec<WrittenVersion>,
    pub linked: Vec<WrittenLinkVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommitError<X> {
    #[error("{message}", message = norn_checker::IDENTITY_REUSE_MESSAGE)]
    IdentityReuse,
    #[error("link mutation requires unclassified decision inputs")]
    ClassifiedLinkMutation,
    #[error("{code}: normalized key {owner}/{key} collides", code = norn_checker::IDENTITY_COLLISION)]
    IdentityCollision {
        owner: String,
        key: String,
        conflicts: Box<[FactKey; 2]>,
    },
    #[error("{key} is immutable")]
    ImmutableObject { key: FactKey },
    #[error("{key} is in an immutable state; only a declared transition can change it")]
    ImmutableStateWrite { key: FactKey },
    #[error("{key}: {property} is set at creation and cannot change")]
    CreateOnlyField { key: FactKey, property: String },
    #[error("core.txn.atomic_boundary: dependency {key} is outside the supported local profile")]
    AtomicBoundary { key: FactKey },
    #[error("core.txn.atomic_boundary: consumed delivery {consumed} is outside the local profile")]
    AtomicDeliveryBoundary { consumed: Consumed },
    #[error("{key} is protected by an owned child collection transaction")]
    OwnedRowsProtected { key: FactKey },
    #[error("{key} violates derived aggregate consistency: {reason}")]
    DerivedAggregateViolation { key: FactKey, reason: String },
    #[error("{key} violates reversal discipline: {reason}")]
    ReversalViolation { key: FactKey, reason: String },
    #[error("fact {key} appears more than once in one commit")]
    DuplicateKey { key: FactKey },
    #[error("{consumed} is not pending")]
    NotPending { consumed: Consumed },
    #[error("action.receipt_not_accepted: {consumed} is no longer accepted")]
    ReceiptNotAccepted { consumed: Consumed },
    #[error("fact {key} version conflict: expected {expected}, current {current}")]
    Conflict {
        key: FactKey,
        expected: FactVersion,
        current: FactVersion,
    },
    #[error("link {key} appears more than once in one commit")]
    DuplicateLink { key: Box<LinkKey> },
    #[error("{field} is {actual_bytes} bytes; the limit is {max_bytes} bytes")]
    IdentifierTooLong {
        field: &'static str,
        actual_bytes: usize,
        max_bytes: usize,
    },
    #[error("link {key} version conflict: expected {expected}, current {current}")]
    LinkConflict {
        key: Box<LinkKey>,
        expected: FactVersion,
        current: FactVersion,
    },
    #[error("link targets changed after reading {link} from {source_key}")]
    LinkReadConflict { source_key: FactKey, link: String },
    #[error("host cannot verify the bounded link read {link} from {source_key}")]
    UnsupportedLinkRead { source_key: FactKey, link: String },
    #[error("link read {link} from {source_key} appears more than once")]
    DuplicateLinkRead { source_key: FactKey, link: String },
    #[error("link read {link} from {source_key} has size {actual}; limit is {max}")]
    LinkReadTooLarge {
        source_key: FactKey,
        link: String,
        actual: usize,
        max: usize,
    },
    #[error("link read {link} from {source_key} is not a canonical complete set")]
    InvalidLinkRead { source_key: FactKey, link: String },
    #[error("objects matching a predicate read over {object_type:?} changed")]
    PredicateReadConflict { object_type: ObjectTypeName },
    #[error("host cannot verify a predicate read over {object_type:?}")]
    UnsupportedPredicateRead { object_type: ObjectTypeName },
    #[error("predicate read over {object_type:?} is invalid: {reason}")]
    InvalidPredicateRead {
        object_type: ObjectTypeName,
        reason: &'static str,
    },
    #[error("link {key} would dangle: {missing} does not exist")]
    DanglingLink { key: Box<LinkKey>, missing: FactKey },
    #[error("link {key} is not a declared link to an admitted target type")]
    LinkTarget { key: Box<LinkKey> },
    #[error("link {key} exceeds its declared cardinality at {endpoint}")]
    LinkCardinality {
        key: Box<LinkKey>,
        endpoint: FactKey,
    },
    #[error("{parent} has no required link {link}")]
    LinkRequired { parent: FactKey, link: String },
    #[error("{key} cannot be written as this type")]
    TypeMismatch { key: FactKey },
    #[error("{key}: effective object values were refused: {reason}")]
    EffectiveValues { key: FactKey, reason: String },
    #[error("{key}: {reason}")]
    TraversalLimitExceeded { key: FactKey, reason: String },
    #[error("accounting posting for {key} was refused: {reason:?}")]
    AccountingPosting {
        key: FactKey,
        reason: AccountingError,
    },
    #[error("{key}: invariant {} on {:?} was refused: {message}", id.as_str(), owner)]
    InvariantViolation {
        key: Box<FactKey>,
        owner: InvariantOwner,
        version: String,
        id: InvariantId,
        message: String,
        outcome: Box<DataQualityOutcome>,
    },
    #[error("invariant evaluation for {key} exceeded the {limit}-unit commit budget")]
    InvariantBudgetExceeded { key: FactKey, limit: u64 },
    #[error("{key}: invariant model is missing interface {interface}")]
    InvariantModel { key: FactKey, interface: String },
    #[error("observation authorization did not match its prepared commit")]
    ObservationAuthorization,
    #[error("commit emitted {actual} events, limit is {limit}")]
    EventLimitExceeded { limit: u32, actual: usize },
    #[error("fact version or ledger sequence overflow")]
    Overflow,
    #[error("cell host failure")]
    Host(#[source] X),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SerializationLane {
    Cell,
    Entity { key: FactKey },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkMarkingsLookup {
    Known(std::collections::BTreeSet<String>),
    Unavailable,
}

pub trait CellHost {
    type Event;
    type Command;
    type Input;
    type Error: std::error::Error;

    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error>;

    fn supports_reference_reads(&self) -> bool {
        false
    }
    fn supports_projected_read(&self, _object_type: &ObjectTypeName, _properties: &[&str]) -> bool {
        false
    }
    fn load_reference(
        &self,
        _key: &FactKey,
        _max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        Ok(None)
    }
    fn load_projected(
        &self,
        _key: &FactKey,
        _properties: &[&str],
        _max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        Ok(None)
    }
    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        let _ = (key, max_bytes);
        Ok(None)
    }

    fn resolve_accepted_receipt(
        &self,
        _reference: &crate::receipt_binding::ReceiptReference,
        _manifest: &norn_ir::function::Digest,
    ) -> Result<
        Option<crate::receipt_binding::ReceiptBinding<JsonObject>>,
        crate::receipt_binding::ReceiptBindingError<Self::Error>,
    > {
        Ok(None)
    }
    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Self::Error>;
    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        let _ = (source, link, max_targets, max_key_bytes);
        Ok(None)
    }
    fn read_link_sources(
        &self,
        target: &FactKey,
        (holder, link): (&ObjectTypeName, &str),
        max_sources: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        let _ = (target, holder, link, max_sources, max_key_bytes);
        Ok(None)
    }
    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, Self::Error> {
        let _ = (predicate, max_members, max_bytes);
        Ok(None)
    }
    fn read_predicate_for_action(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
        authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Result<PredicateActionRead, Self::Error> {
        let Some(mut objects) =
            self.read_predicate(predicate, usize::MAX.saturating_sub(1), max_bytes)?
        else {
            return Ok(PredicateActionRead::Concealed);
        };
        if objects.iter().any(|object| !authorize(object)) {
            return Ok(PredicateActionRead::Concealed);
        }
        objects.truncate(max_members.saturating_add(1));
        Ok(PredicateActionRead::Admitted(objects))
    }
    fn fact_property_markings(
        &self,
        _key: &FactKey,
        _version: FactVersion,
        _properties: Option<&[&str]>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, Self::Error> {
        Ok(None)
    }
    fn supports_v2_commit(&self) -> bool {
        false
    }
    fn link_markings(&self, _key: &LinkKey) -> Result<LinkMarkingsLookup, Self::Error> {
        Ok(LinkMarkingsLookup::Unavailable)
    }
    fn stores_link_markings(&self, _key: &LinkKey) -> Result<bool, Self::Error> {
        Ok(true)
    }
    fn refuses_for_good(&self, _error: &Self::Error) -> bool {
        false
    }
    fn commit(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>>;
    fn commit_action_quantity(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _requests: &[norn_ir::quantity_ledger::QuantityRequest],
        _idempotency_key: &str,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        Err(CommitError::ObservationAuthorization)
    }
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the one-use kernel proof is consumed at the host boundary"
    )]
    fn commit_action_references(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _proof: crate::action_commit::ActionReferenceReads,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        if let Some((request, key)) = quantity {
            self.commit_action_quantity(commit, std::slice::from_ref(request), key)
        } else {
            self.commit(commit)
        }
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "the one-use authorization is consumed at the host boundary"
    )]
    fn commit_owned_rows(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        if proof.quantity().is_some() {
            return Err(CommitError::ObservationAuthorization);
        }
        self.commit(commit)
    }

    fn commit_stamped(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _proof: crate::CreatorStampProof,
        _references: Option<crate::action_commit::ActionReferenceReads>,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        match quantity {
            Some((request, key)) => {
                self.commit_action_quantity(commit, std::slice::from_ref(request), key)
            }
            None => self.commit(commit),
        }
    }

    fn commit_action_with_quantity_mode(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        stamp: Option<crate::CreatorStampProof>,
        references: Option<crate::action_commit::ActionReferenceReads>,
        quantity: Option<(
            &norn_ir::quantity_ledger::QuantityRequest,
            &str,
            QuantityFenceMode,
        )>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        if matches!(quantity, Some((_, _, QuantityFenceMode::AutoResolve))) {
            return Err(CommitError::ObservationAuthorization);
        }
        let q = quantity.map(|(request, key, _)| (request, key));
        if let Some(proof) = stamp {
            self.commit_stamped(commit, proof, references, q)
        } else if let Some((request, key)) = q {
            if let Some(proof) = references {
                self.commit_action_references(commit, proof, Some((request, key)))
            } else {
                self.commit_action_quantity(commit, std::slice::from_ref(request), key)
            }
        } else if let Some(proof) = references {
            self.commit_action_references(commit, proof, None)
        } else {
            self.commit(commit)
        }
    }

    fn commit_v2(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        admitted: &crate::action_commit::v2_commit::V2Admitted,
        stamp: Option<crate::CreatorStampProof>,
        references: Option<crate::action_commit::ActionReferenceReads>,
        quantity: Option<(
            &norn_ir::quantity_ledger::QuantityRequest,
            &str,
            QuantityFenceMode,
        )>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        if !admitted.fences().is_empty() {
            return Err(CommitError::ObservationAuthorization);
        }
        admitted.check_publication(&commit, |_| Err(CommitError::ObservationAuthorization))?;
        self.commit_action_with_quantity_mode(commit, stamp, references, quantity)
    }

    fn commit_v2_owned_rows(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        admitted: &crate::action_commit::v2_commit::V2Admitted,
        references: Option<crate::action_commit::ActionReferenceReads>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        if !admitted.fences().is_empty() || references.is_some() {
            return Err(CommitError::ObservationAuthorization);
        }
        admitted.check_publication(&commit, |_| Err(CommitError::ObservationAuthorization))?;
        self.commit_owned_rows(commit, proof)
    }

    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error>;

    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error>;

    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error>;

    fn serialize_by(&self, _key: &FactKey) -> SerializationLane {
        SerializationLane::Cell
    }

    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), Self::Error>;
}
