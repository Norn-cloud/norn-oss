#![doc = " The four-verb [`CellHost`] trait."]
#![doc = ""]
#![doc = " The impure perimeter of a tenant cell is exactly four verbs, exposed to the"]
#![doc = " kernel as this one trait and implemented once per host (the native"]
#![doc = " `norn-cell` test driver, the TypeScript Durable Objects shim). It"]
#![doc = " replaces the 2026-09-09 `DurableContext`: there is no `run_step`,"]
#![doc = " `await_signal`, or child spawn, and no workflow API of any kind."]
#![doc = ""]
#![doc = " 1. **commit** ([`CellHost::commit`]) — apply fact and link writes, append ledger"]
#![doc = "    events, and enqueue the resulting commands and timers **in one"]
#![doc = "    transaction**, while consuming the delivery that triggered the turn."]
#![doc = "    There is no dual write inside the cell."]
#![doc = " 2. **perform** ([`CellHost::perform`]) — execute the oldest pending"]
#![doc = "    command against the outside world, idempotently, and hand its result back"]
#![doc = "    as a kernel input."]
#![doc = " 3. **observe** ([`CellHost::observe`]) — hand the next external observation"]
#![doc = "    (connector, CDC, webhook) back as a kernel input, with its provenance."]
#![doc = " 4. **clock** ([`CellHost::clock`]) — hand the next due timer back as a"]
#![doc = "    kernel input."]
#![doc = ""]
#![doc = " Plus the two hooks the ruling names beside them: [`CellHost::serialize_by`]"]
#![doc = " (per-entity ordering on hosts with concurrent writers, §7) and"]
#![doc = " [`CellHost::publish`] (reactive-query push after a commit, §10), and the"]
#![doc = " read side [`CellHost::load`], which is not an effect: it reads the cell's"]
#![doc = " own committed state, which is a function of the commit order."]
#![doc = ""]
#![doc = " # Delivery and exactly-once consumption"]
#![doc = ""]
#![doc = " `perform`, `observe`, and `clock` *peek*: each returns the next pending"]
#![doc = " delivery without removing it, and returns the same delivery again until a"]
#![doc = " commit consumes it ([`CellCommit::consumes`]). Consumption is part of the"]
#![doc = " commit transaction, so a crash between delivery and commit redelivers the"]
#![doc = " input, and a committed turn never sees its input again. `perform` executes"]
#![doc = " a command at most once per generation: a redelivered result is the recorded"]
#![doc = " one."]
#![doc = ""]
#![doc = " # Synchronous and sans-IO"]
#![doc = ""]
#![doc = " The trait is synchronous and its data is plain serializable values: the"]
#![doc = " kernel stays `wasm32`, performs no IO itself, and the host decides how a"]
#![doc = " verb reaches storage or the network. [`check_commit`] is the pure,"]
#![doc = " host-independent admission check every host runs before applying an"]
#![doc = " ordinary commit, so all hosts refuse the same commits in the same order."]
#![doc = " The kernel's parent/owned-row action uses the separate in-process"]
#![doc = " [`OwnedRowsCommitProof`] path; portable serialized commits never carry that"]
#![doc = " authority."]

use std::fmt;

use norn_ir::posting::AccountingError;
use norn_ir::{DataQualityOutcome, InvariantId, InvariantOwner};
use serde::{Deserialize, Serialize};

pub use norn_ir::{
    ArtifactEnvelope, ConsumptionMode, InterfaceDef, Link, LinkCardinality, LinkId, Multiplicity,
    ObjectTypeDef, ObjectTypeName, PropertyTypeDef, ResourceStatus,
};

#[doc = " An object's property values, a command payload, or a timer payload: an"]
#[doc = " exact runtime object ([`norn_ir::RuntimeObject`]). Numbers are"]
#[doc = " exact decimals; nothing on the runtime path passes through `f64`."]
pub type JsonObject = norn_ir::RuntimeObject;

#[doc = " One exact runtime value ([`norn_ir::RuntimeValue`])."]
pub type JsonValue = norn_ir::RuntimeValue;

pub use crate::cell_host_proofs::{OwnedRowsCommitProof, QuantityFenceMode};
pub use crate::commit::CommitModel;
use crate::effect::{CommandId, Effect, Generation, Timer, TimerId};
use crate::observations::LogicalTime;
pub use crate::predicate_read::{
    PredicateActionRead, PredicateObject, PredicateQuery, PredicateReadExpectation,
    PredicateReadMember,
};

#[doc = " Identity of one ontology object in a cell: its type and identity key."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FactKey {
    #[doc = " The object type."]
    pub object_type: ObjectTypeName,
    #[doc = " The object's identity key value."]
    pub key: String,
}

impl FactKey {
    #[doc = " The key of object `key` of type `object_type`."]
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

#[doc = " Version of one object, bumped by every committed write to it."]
#[doc = ""]
#[doc = " [`FactVersion::ABSENT`] (`0`) means the object was never written. A delete"]
#[doc = " bumps the version and leaves a tombstone, so versions never repeat for a"]
#[doc = " key and a compare-and-swap can never be fooled by delete-then-recreate."]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct FactVersion(pub u64);

impl FactVersion {
    #[doc = " The version of an object that was never written."]
    pub const ABSENT: Self = Self(0);

    #[doc = " ID-STABLE-1: distinguish a retained deletion from an unwritten identity."]
    #[must_use]
    pub const fn has_committed_deletion(self, live: bool) -> bool {
        crate::version_check::has_committed_deletion(self.0, live)
    }

    #[doc = " The next version, or `None` on overflow."]
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match crate::version_check::checked_next_version(self.0) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

#[doc = " Compile-time boundary checks against the public version operation."]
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

#[doc = " The committed state of one object as [`CellHost::load`] reads it."]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactState {
    #[doc = " The object's version ([`FactVersion::ABSENT`] if never written)."]
    pub version: FactVersion,
    #[doc = " Its property values; `None` when absent or deleted."]
    pub values: Option<JsonObject>,
}

#[doc = " One bounded fact read, including the concrete type when the requested"]
#[doc = " type is a supertype. The kernel uses `state` for CAS and preconditions and"]
#[doc = " the concrete type for object-level read authorization."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundedFact {
    #[doc = " Concrete object type when the object exists; `None` when absent."]
    pub concrete_type: Option<ObjectTypeName>,
    #[doc = " The committed state at the requested key's version boundary."]
    pub state: FactState,
}

impl FactState {
    #[doc = " Whether the object currently exists."]
    #[must_use]
    pub const fn exists(&self) -> bool {
        self.values.is_some()
    }
}

#[doc = " A compare-and-swap expectation on an object the turn read but does not"]
#[doc = " write (for example an object a guard read)."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactExpectation {
    #[doc = " The object."]
    pub key: FactKey,
    #[doc = " The version the turn read."]
    pub expected: FactVersion,
}

#[doc = " One live target observed while reading a complete bounded link slice."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkReadTarget {
    #[doc = " The observed link identity."]
    pub key: LinkKey,
    #[doc = " The version observed for that link."]
    pub version: FactVersion,
}

#[doc = " A complete, bounded read of one source/link adjacency set."]
#[doc = ""]
#[doc = " Unlike a sequence of per-link expectations this also protects against"]
#[doc = " phantom additions and removals: the commit compares the entire ordered"]
#[doc = " target set, including each target link's version."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkReadExpectation {
    #[doc = " The source object whose adjacency set was read."]
    pub source: FactKey,
    #[doc = " The declared link name."]
    pub link: String,
    #[doc = " Every live target observed, in canonical target-key order."]
    pub targets: Vec<LinkReadTarget>,
}

#[doc = " What a write does to an object."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FactMutation {
    #[doc = " Replace the object's property values (create or update)."]
    Put {
        #[doc = " The complete property values after the write."]
        values: JsonObject,
    },
    #[doc = " Delete the object, leaving a tombstone version."]
    Delete,
}

#[doc = " One object write, guarded by the version the turn read."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactWrite {
    #[doc = " The object."]
    pub key: FactKey,
    #[doc = " The version the turn read; the write commits only if it is current."]
    pub expected: FactVersion,
    #[doc = " The mutation."]
    pub mutation: FactMutation,
}

#[doc = " Identity of one link between two objects: its source, the link id"]
#[doc = " declared on the source's type, and its target."]
#[doc = ""]
#[doc = " Links are versioned like objects: every committed change to a link bumps"]
#[doc = " its version, and a removed link keeps its version, so a compare-and-swap"]
#[doc = " on a link can never be fooled by remove-then-add."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkKey {
    #[doc = " The source object."]
    pub source: FactKey,
    #[doc = " The link id on the source object's type."]
    pub link: String,
    #[doc = " The target object."]
    pub target: FactKey,
}

impl LinkKey {
    #[doc = " The link `link` from `source` to `target`."]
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

#[doc = " The committed state of one link as [`CellHost::load_link`] reads it."]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkState {
    #[doc = " The link's version ([`FactVersion::ABSENT`] if never written)."]
    pub version: FactVersion,
    #[doc = " Its link property values; `None` when absent or removed."]
    pub values: Option<JsonObject>,
}

impl LinkState {
    #[doc = " Whether the link currently exists."]
    #[must_use]
    pub const fn exists(&self) -> bool {
        self.values.is_some()
    }
}

#[doc = " What a link write does."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LinkMutation {
    #[doc = " Add the link, or replace its link property values. Both endpoints"]
    #[doc = " must exist once the commit's object writes apply."]
    Add {
        #[doc = " The complete link property values after the write."]
        values: JsonObject,
    },
    #[doc = " Remove the link, keeping its version."]
    Remove,
}

#[doc = " One link write, guarded by the version the turn read, exactly like a"]
#[doc = " [`FactWrite`]."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkWrite {
    #[doc = " The link."]
    pub key: LinkKey,
    #[doc = " The version the turn read; the write commits only if it is current."]
    pub expected: FactVersion,
    #[doc = " The mutation."]
    pub mutation: LinkMutation,
}

#[doc = " Opaque identity of one external observation; the host ingests each id at"]
#[doc = " most once."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ObservationId(pub String);

#[doc = " Where an observed fact came from (: provenance is"]
#[doc = " mandatory for ingested facts)."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provenance {
    #[doc = " The source system (`ERPNext`)."]
    pub source: String,
    #[doc = " The record's identity in the source (`Employee/EMP182`)."]
    pub source_id: String,
    #[doc = " When the host observed it."]
    pub observed_at: LogicalTime,
    #[doc = " The mapping version that produced the input."]
    pub mapping_version: String,
}

#[doc = " One external observation delivered by [`CellHost::observe`]."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observed<I> {
    #[doc = " The observation's identity."]
    pub id: ObservationId,
    #[doc = " Its provenance."]
    pub provenance: Provenance,
    #[doc = " The kernel input it maps to."]
    pub input: I,
}

#[doc = " The result of one performed command, delivered by [`CellHost::perform`]."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Performed<I> {
    #[doc = " The command that was performed."]
    pub command: CommandId,
    #[doc = " The generation it was performed under."]
    pub generation: Generation,
    #[doc = " The kernel input its result maps to."]
    pub input: I,
}

#[doc = " Which pending delivery a commit consumes."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Consumed {
    #[doc = " A due timer delivered by [`CellHost::clock`]. The incarnation is part"]
    #[doc = " of the identity: a timer rescheduled since delivery (even with the same"]
    #[doc = " id, due time, and payload) is a different timer."]
    Timer {
        #[doc = " The timer."]
        id: TimerId,
        #[doc = " The ledger position of the commit that scheduled it."]
        incarnation: LedgerSeq,
    },
    #[doc = " A command result delivered by [`CellHost::perform`]."]
    Result {
        #[doc = " The command."]
        command: CommandId,
        #[doc = " The generation it was performed under."]
        generation: Generation,
    },
    #[doc = " An observation delivered by [`CellHost::observe`]."]
    Observation {
        #[doc = " The observation."]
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

#[doc = " A due timer delivered by [`CellHost::clock`]."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DueTimer<T> {
    #[doc = " The timer as scheduled."]
    pub timer: Timer<T>,
    #[doc = " The ledger position of the commit that scheduled this incarnation."]
    pub incarnation: LedgerSeq,
}

impl<T> DueTimer<T> {
    #[doc = " The consumption reference for this delivered timer."]
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Timer {
            id: self.timer.id.clone(),
            incarnation: self.incarnation,
        }
    }
}

impl<I> Performed<I> {
    #[doc = " The consumption reference for this delivered result."]
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Result {
            command: self.command.clone(),
            generation: self.generation,
        }
    }
}

impl<I> Observed<I> {
    #[doc = " The consumption reference for this delivered observation."]
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Observation {
            id: self.id.clone(),
        }
    }
}

#[doc = " Everything one turn commits, atomically (the `commit` verb's argument)."]
#[doc = ""]
#[doc = " `E` is the ledger event type, `C` the outbound command payload, and `T`"]
#[doc = " the timer payload (the decider's input type, see [`Timer`])."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellCommit<E, C, T> {
    #[doc = " The delivery this turn consumes, if any."]
    pub consumes: Option<Consumed>,
    #[doc = " Version expectations on objects read but not written."]
    pub reads: Vec<FactExpectation>,
    #[doc = " Object writes, each guarded by the version it read."]
    pub writes: Vec<FactWrite>,
    #[doc = " New ledger events, in order."]
    pub events: Vec<E>,
    #[doc = " Commands and timer changes to enqueue, applied in order."]
    pub effects: Vec<Effect<C, T>>,
    #[doc = " Link writes, each guarded by the version it read, applied after the"]
    #[doc = " object writes. Omitted when empty."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LinkWrite>,
    #[doc = " Complete bounded link sets read by the turn, guarded against phantom"]
    #[doc = " additions/removals at commit. Omitted when empty."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_reads: Vec<LinkReadExpectation>,
    #[doc = " Complete bounded predicate reads by the turn, guarded against phantom"]
    #[doc = " matches at commit ([`crate::predicate_read`]). Omitted when empty."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub predicate_reads: Vec<PredicateReadExpectation>,
}

impl<E, C, T> CellCommit<E, C, T> {
    #[doc = " A commit that changes nothing."]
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

    #[doc = " The same commit, consuming `consumed`."]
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

#[doc = " Position of one commit in the cell's ledger; the first commit is `1`."]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct LedgerSeq(pub u64);

impl LedgerSeq {
    #[doc = " The next position, or `None` on overflow."]
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

#[doc = " An object's version after a commit wrote it."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrittenVersion {
    #[doc = " The object."]
    pub key: FactKey,
    #[doc = " Its new version."]
    pub version: FactVersion,
}

#[doc = " What an accepted commit reports."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitReceipt {
    #[doc = " The commit's ledger position."]
    pub seq: LedgerSeq,
    #[doc = " Every written object and its new version, in write order."]
    pub written: Vec<WrittenVersion>,
    #[doc = " Every written link and its new version, in write order; omitted when empty."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<WrittenLinkVersion>,
}

#[doc = " A link's version after a commit wrote it."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrittenLinkVersion {
    #[doc = " The link."]
    pub key: LinkKey,
    #[doc = " Its new version."]
    pub version: FactVersion,
}

#[doc = " The new versions an admitted commit assigns ([`check_commit`])."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitVersions {
    #[doc = " Each object write's new version, in write order."]
    pub written: Vec<WrittenVersion>,
    #[doc = " Each link write's new version, in write order."]
    pub linked: Vec<WrittenLinkVersion>,
}

#[doc = " Why a commit was refused. On every variant nothing was applied: no write,"]
#[doc = " no event, no enqueue, no consumption."]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommitError<X> {
    #[doc = " ID-STABLE-1: only an authenticated observation can lift this deletion."]
    #[error("{message}", message = norn_checker::IDENTITY_REUSE_MESSAGE)]
    IdentityReuse,
    #[doc = " A visible link mutation would disclose classified decision inputs."]
    #[error("link mutation requires unclassified decision inputs")]
    ClassifiedLinkMutation,
    #[doc = " ID-UNIQUE-1: a normalized business key is occupied in this root/scope/world."]
    #[error("{code}: normalized key {owner}/{key} collides", code = norn_checker::IDENTITY_COLLISION)]
    IdentityCollision {
        #[doc = " The declaring root; no object IDs or key values are exposed."]
        owner: String,
        #[doc = " Declared business-key name."]
        key: String,
        #[doc = " Internal lookup subjects for authorized diagnostics; never displayed."]
        conflicts: Box<[FactKey; 2]>,
    },
    #[doc = " An existing instance of an append-only type was changed or deleted."]
    #[error("{key} is immutable")]
    ImmutableObject {
        #[doc = " The stored object."]
        key: FactKey,
    },
    #[doc = " Atomic closure includes another cell or unknown ownership."]
    #[error("core.txn.atomic_boundary: dependency {key} is outside the supported local profile")]
    AtomicBoundary {
        #[doc = " The first non-local or unresolved dependency."]
        key: FactKey,
    },
    #[doc = " A consumed delivery has foreign or unresolved ownership."]
    #[error("core.txn.atomic_boundary: consumed delivery {consumed} is outside the local profile")]
    AtomicDeliveryBoundary {
        #[doc = " Complete local delivery identity, including generation or incarnation."]
        consumed: Consumed,
    },
    #[doc = " An owned child or manifest was changed without the trusted atomic"]
    #[doc = " parent-and-rows action, or a parent delete omitted that action."]
    #[error("{key} is protected by an owned child collection transaction")]
    OwnedRowsProtected {
        #[doc = " The protected object or parent."]
        key: FactKey,
    },
    #[doc = " An object appears more than once across `reads` and `writes`."]
    #[error("fact {key} appears more than once in one commit")]
    DuplicateKey {
        #[doc = " The repeated object."]
        key: FactKey,
    },
    #[doc = " The consumed delivery is not pending (already consumed, rescheduled,"]
    #[doc = " re-issued, or never delivered)."]
    #[error("{consumed} is not pending")]
    NotPending {
        #[doc = " The reference the commit named."]
        consumed: Consumed,
    },
    #[doc = " RECEIPT-CONSUME-1: inside the commit, the host refuses to accept the"]
    #[doc = " consumed Function result (authority, deadline, or no recheck)."]
    #[error("action.receipt_not_accepted: {consumed} is no longer accepted")]
    ReceiptNotAccepted {
        #[doc = " The delivery the commit named."]
        consumed: Consumed,
    },
    #[doc = " Compare-and-swap failed: the object changed since the turn read it."]
    #[error("fact {key} version conflict: expected {expected}, current {current}")]
    Conflict {
        #[doc = " The object."]
        key: FactKey,
        #[doc = " The version the turn read."]
        expected: FactVersion,
        #[doc = " The version now committed."]
        current: FactVersion,
    },
    #[doc = " A link appears more than once in `links`."]
    #[error("link {key} appears more than once in one commit")]
    DuplicateLink {
        #[doc = " The repeated link."]
        key: Box<LinkKey>,
    },
    #[doc = " An object or link identity exceeds its admitted UTF-8 byte budget."]
    #[error("{field} is {actual_bytes} bytes; the limit is {max_bytes} bytes")]
    IdentifierTooLong {
        #[doc = " The identity component that exceeded its limit."]
        field: &'static str,
        #[doc = " The component's UTF-8 byte length."]
        actual_bytes: usize,
        #[doc = " The maximum permitted byte length."]
        max_bytes: usize,
    },
    #[doc = " Compare-and-swap failed on a link: it changed since the turn read it."]
    #[error("link {key} version conflict: expected {expected}, current {current}")]
    LinkConflict {
        #[doc = " The link."]
        key: Box<LinkKey>,
        #[doc = " The version the turn read."]
        expected: FactVersion,
        #[doc = " The version now committed."]
        current: FactVersion,
    },
    #[doc = " A complete bounded link set read by an action changed before commit."]
    #[error("link targets changed after reading {link} from {source_key}")]
    LinkReadConflict {
        #[doc = " The source whose adjacency set was read."]
        source_key: FactKey,
        #[doc = " The declared link."]
        link: String,
    },
    #[doc = " A host cannot verify the complete target set needed for a link read."]
    #[error("host cannot verify the bounded link read {link} from {source_key}")]
    UnsupportedLinkRead {
        #[doc = " The source whose adjacency set was read."]
        source_key: FactKey,
        #[doc = " The declared link."]
        link: String,
    },
    #[doc = " A source/link pair appears more than once in link read expectations."]
    #[error("link read {link} from {source_key} appears more than once")]
    DuplicateLinkRead {
        #[doc = " The source whose adjacency set was read."]
        source_key: FactKey,
        #[doc = " The declared link."]
        link: String,
    },
    #[doc = " A link-read set exceeds the shared admitted count or byte bound."]
    #[error("link read {link} from {source_key} has size {actual}; limit is {max}")]
    LinkReadTooLarge {
        #[doc = " The source whose adjacency set was read."]
        source_key: FactKey,
        #[doc = " The declared link."]
        link: String,
        #[doc = " Observed target count or aggregate target-key bytes."]
        actual: usize,
        #[doc = " Maximum admitted count or byte size, matching `actual`."]
        max: usize,
    },
    #[doc = " A target in a complete link-read set does not match its source/link or"]
    #[doc = " appears out of canonical order."]
    #[error("link read {link} from {source_key} is not a canonical complete set")]
    InvalidLinkRead {
        #[doc = " The source whose adjacency set was read."]
        source_key: FactKey,
        #[doc = " The declared link."]
        link: String,
    },
    #[doc = " The members of a predicate read changed before commit: an object"]
    #[doc = " moved into or out of the predicate, or a member changed."]
    #[error("objects matching a predicate read over {object_type:?} changed")]
    PredicateReadConflict {
        #[doc = " The predicate's type."]
        object_type: ObjectTypeName,
    },
    #[doc = " A host cannot verify the complete member set of a predicate read."]
    #[error("host cannot verify a predicate read over {object_type:?}")]
    UnsupportedPredicateRead {
        #[doc = " The predicate's type."]
        object_type: ObjectTypeName,
    },
    #[doc = " A predicate read is malformed or exceeds its bounds."]
    #[error("predicate read over {object_type:?} is invalid: {reason}")]
    InvalidPredicateRead {
        #[doc = " The predicate's type."]
        object_type: ObjectTypeName,
        #[doc = " What is wrong."]
        reason: &'static str,
    },
    #[doc = " A link would be added to an object that does not exist once the"]
    #[doc = " commit's object writes apply."]
    #[error("link {key} would dangle: {missing} does not exist")]
    DanglingLink {
        #[doc = " The link."]
        key: Box<LinkKey>,
        #[doc = " The missing endpoint."]
        missing: FactKey,
    },
    #[doc = " A link names a link its source's type does not declare, or a target"]
    #[doc = " type the declaration does not admit. A host without a model"]
    #[doc = " declares no links."]
    #[error("link {key} is not a declared link to an admitted target type")]
    LinkTarget {
        #[doc = " The link."]
        key: Box<LinkKey>,
    },
    #[doc = " The commit would give a to-one link two targets from one source, or a"]
    #[doc = " from-one link two sources into one target."]
    #[error("link {key} exceeds its declared cardinality at {endpoint}")]
    LinkCardinality {
        #[doc = " The first link write that exceeds it."]
        key: Box<LinkKey>,
        #[doc = " The endpoint with too many links."]
        endpoint: FactKey,
    },
    #[doc = " A touched source object has no link for a required link declaration."]
    #[error("{parent} has no required link {link}")]
    LinkRequired {
        #[doc = " The parent object."]
        parent: FactKey,
        #[doc = " The required link id."]
        link: String,
    },
    #[doc = " An object is written through a type other than its live concrete type"]
    #[doc = " (one object, one concrete type; delete it first)."]
    #[error("{key} is live as {}; write it as that type", concrete.as_str())]
    TypeMismatch {
        #[doc = " The write."]
        key: FactKey,
        #[doc = " The live object's concrete type."]
        concrete: ObjectTypeName,
    },
    #[doc = " An effective property default cannot be represented as an exact"]
    #[doc = " runtime value, so the post-commit object cannot be materialized."]
    #[error("{key}: effective object values were refused: {reason}")]
    EffectiveValues {
        #[doc = " The object whose effective values failed to materialize."]
        key: FactKey,
        #[doc = " Why a declared default was not an exact runtime value."]
        reason: String,
    },
    #[doc = " A complete acyclic relation proof exceeded the commit traversal budget."]
    #[error("{key}: {reason}")]
    TraversalLimitExceeded {
        #[doc = " The source whose relation could not be proven within the budget."]
        key: FactKey,
        #[doc = " The exhausted traversal budget."]
        reason: String,
    },
    #[doc = " A declared accounting-leg posting group is malformed, unbalanced, or"]
    #[doc = " attempts to mutate an already committed leg. Nothing was applied."]
    #[error("accounting posting for {key} was refused: {reason:?}")]
    AccountingPosting {
        #[doc = " The leg record that failed admission."]
        key: FactKey,
        #[doc = " The stable accounting authority refusal."]
        reason: AccountingError,
    },
    #[doc = " A final object value violates a declared object or interface"]
    #[doc = " invariant. The owning declaration and id form its stable identity."]
    #[error("{key}: invariant {} on {:?} was refused: {message}", id.as_str(), owner)]
    InvariantViolation {
        #[doc = " The object whose final value failed admission."]
        key: Box<FactKey>,
        #[doc = " The object type or interface that declared the invariant."]
        owner: InvariantOwner,
        #[doc = " Canonical digest of the owning declaration at evaluation."]
        version: String,
        #[doc = " The invariant identity within its owner."]
        id: InvariantId,
        #[doc = " The invariant's human-readable refusal message."]
        message: String,
        #[doc = " Why evaluation did not produce `true`."]
        outcome: Box<DataQualityOutcome>,
    },
    #[doc = " Runtime evaluation of all final values in one commit exceeded the"]
    #[doc = " existing deterministic expression budget."]
    #[error("invariant evaluation for {key} exceeded the {limit}-unit commit budget")]
    InvariantBudgetExceeded {
        #[doc = " The object being evaluated when the budget was exhausted."]
        key: FactKey,
        #[doc = " The per-commit unit ceiling."]
        limit: u64,
    },
    #[doc = " A runtime type catalog references an interface that it did not retain."]
    #[error("{key}: invariant model is missing interface {interface}")]
    InvariantModel {
        #[doc = " The object whose model resolution failed."]
        key: FactKey,
        #[doc = " The unresolved interface name."]
        interface: String,
    },
    #[doc = " An observed write did not match its opaque prepared authorization, or"]
    #[doc = " its findings differed from the shared final-state evaluation."]
    #[error("observation authorization did not match its prepared commit")]
    ObservationAuthorization,
    #[doc = " The complete commit, including generated findings and"]
    #[doc = " bookkeeping events, exceeds the existing event envelope."]
    #[error("commit emitted {actual} events, limit is {limit}")]
    EventLimitExceeded {
        #[doc = " The profile's event ceiling."]
        limit: u32,
        #[doc = " Total event count after private findings were appended."]
        actual: usize,
    },
    #[doc = " A version or the ledger sequence would overflow."]
    #[error("fact version or ledger sequence overflow")]
    Overflow,
    #[doc = " The host failed; nothing was applied."]
    #[error("cell host failure")]
    Host(#[source] X),
}

#[doc = " How a host orders commits that touch an object."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SerializationLane {
    #[doc = " One writer for the whole cell: total order over every commit."]
    Cell,
    #[doc = " Total order per entity, causal order across entities."]
    Entity {
        #[doc = " The entity whose lane the commit joins."]
        key: FactKey,
    },
}

#[doc = " Result of querying persisted per-link classification markings from a [`CellHost`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkMarkingsLookup {
    #[doc = " The host tracks per-link classification markings and returned the exact set for this link."]
    Known(std::collections::BTreeSet<String>),
    #[doc = " The host does not track per-link classification markings; governed callers fail closed when markings apply."]
    Unavailable,
}

#[doc = " The impure perimeter of one tenant cell: four verbs plus the ordering and"]
#[doc = " publish hooks (see the module docs)."]
#[doc = ""]
#[doc = " Implementations are synchronous. Every verb either completes or returns an"]
#[doc = " error having changed nothing; [`CellHost::commit`] is all-or-nothing over"]
#[doc = " writes, events, enqueues, and consumption."]
pub trait CellHost {
    #[doc = " Ledger event type."]
    type Event;
    #[doc = " Outbound command payload."]
    type Command;
    #[doc = " Kernel input carried by timers, results, and observations."]
    type Input;
    #[doc = " Host failure."]
    type Error: std::error::Error;

    #[doc = " Reads the committed state of one object (not an effect verb)."]
    #[doc = " Model-backed hosts expose valid temporal properties in canonical form"]
    #[doc = " under the concrete effective contract, including legacy stored values."]
    #[doc = " Consumers may authorize or evaluate this state immediately; they do"]
    #[doc = " not normalize loaded values. Invalid observation evidence is retained."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The host's read failure."]
    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error>;

    #[doc = " Whether this host implements identity/version-only reference reads."]
    fn supports_reference_reads(&self) -> bool {
        false
    }
    #[doc = " Whether this host implements budgeted physical-column projected reads"]
    #[doc = " for `object_type` and its concrete subtypes without metering unread fields."]
    fn supports_projected_read(&self, _object_type: &ObjectTypeName, _properties: &[&str]) -> bool {
        false
    }
    #[doc = " Read only an object's concrete identity and version (empty value map)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A host read failure. Unsupported hosts return `Ok(None)`."]
    fn load_reference(
        &self,
        _key: &FactKey,
        _max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        Ok(None)
    }
    #[doc = " Read only an object's concrete identity, version, and `properties`,"]
    #[doc = " charging only metadata and selected columns against `max_bytes`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A host read failure. Unsupported hosts return `Ok(None)`."]
    fn load_projected(
        &self,
        _key: &FactKey,
        _properties: &[&str],
        _max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        Ok(None)
    }
    #[doc = " Read one fact charged against `max_bytes` before decoding; `None` means"]
    #[doc = " unsupported or over budget (callers fail closed)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns the host read failure."]
    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        let _ = (key, max_bytes);
        Ok(None)
    }

    #[doc = " Resolve and authenticate an unconsumed receipt within this cell's scope,"]
    #[doc = " world and pinned Function manifest (RECEIPT-EFFECT-1). `Ok(None)` means"]
    #[doc = " unsupported and the action refuses; a binding alone neither commits nor"]
    #[doc = " consumes the receipt—the accepting commit consumes `Acceptance::consumed`"]
    #[doc = " in the same transaction, and the host's pending check refuses reuse."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A typed binding refusal or [`crate::receipt_binding::ReceiptBindingError::Store`]."]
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
    #[doc = " Reads the committed state of one link (not an effect verb); temporal"]
    #[doc = " properties follow the same read contract as [`Self::load`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The host's read failure."]
    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Self::Error>;
    #[doc = " Reads the complete, bounded live target set for one declared outgoing"]
    #[doc = " link in key order; refuses lists exceeding `max_targets` or aggregate"]
    #[doc = " target-key bytes exceeding `max_key_bytes` (`None` = unsupported/over bound)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns the host read failure."]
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
    #[doc = " Reads every live object matching `predicate` for a turn; returns at most"]
    #[doc = " `max_members + 1` objects within `max_bytes`, or `None` when unsupported/over bound."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns the host read failure."]
    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, Self::Error> {
        let _ = (predicate, max_members, max_bytes);
        Ok(None)
    }
    #[doc = " Reads matching predicate objects for an action, running `authorize` on"]
    #[doc = " every matched row before surfacing host-side dispute refusals."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns the host read failure once every matched row is authorized."]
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
    #[doc = " Effective dynamic and schema markings on `key` at `version` for"]
    #[doc = " `properties` (`Some(&[])` inspects occurrence only; `Some(props)`"]
    #[doc = " inspects occurrence plus each named property; `None` inspects"]
    #[doc = " occurrence plus all stored properties). Returns `Ok(None)` when the"]
    #[doc = " host does not track dynamic marking snapshots."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A host storage error."]
    fn fact_property_markings(
        &self,
        _key: &FactKey,
        _version: FactVersion,
        _properties: Option<&[&str]>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, Self::Error> {
        Ok(None)
    }
    #[doc = " Whether this host enforces the v2 commit pipeline end to end: claim"]
    #[doc = " fences on its CAS, snapshot markings, and the commit-recorded clock."]
    #[doc = " Hosts that do not refuse every v2 call."]
    fn supports_v2_commit(&self) -> bool {
        false
    }
    #[doc = " Classification markings persisted on the live link `key`. Returns"]
    #[doc = " `Ok(LinkMarkingsLookup::Unavailable)` when the host does not track"]
    #[doc = " per-link markings; governed callers fail closed when markings apply."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A host storage error."]
    fn link_markings(&self, _key: &LinkKey) -> Result<LinkMarkingsLookup, Self::Error> {
        Ok(LinkMarkingsLookup::Unavailable)
    }
    #[doc = " **commit**: atomically consume the delivery, apply writes and links,"]
    #[doc = " append events, and enqueue effects after [`check_commit`] admits it."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A [`CommitError`]; nothing was applied."]
    fn commit(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>>;
    #[doc = " Atomically commit one proposal and its ordered partition postings."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A commit refusal; nothing was applied."]
    fn commit_action_quantity(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _requests: &[norn_ir::quantity_ledger::QuantityRequest],
        _idempotency_key: &str,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        Err(CommitError::ObservationAuthorization)
    }
    #[doc = " Commit an action with kernel-proved identity and property dependencies."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A commit refusal; nothing was applied."]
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

    #[doc = " Commit the kernel-prepared parent and owned-row transaction."]
    #[doc = ""]
    #[doc = " The opaque proof is not serializable or caller-constructible. Hosts"]
    #[doc = " that run kernel admission must override this method and pass the proof"]
    #[doc = " to `check_commit_owned_rows`; the default preserves compatibility for"]
    #[doc = " simple hosts whose ordinary `commit` already accepts kernel-prepared"]
    #[doc = " commits."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A [`CommitError`]; nothing was applied."]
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

    #[doc = " ACTOR-STAMP-1: a stamped create, with its quantity posting if any, in"]
    #[doc = " one transaction; the default's plain admission refuses the stamp."]
    #[doc = " # Errors"]
    #[doc = " A commit refusal; nothing was applied."]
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

    #[doc = " Commit an action with optional creator stamp, reference proof, and"]
    #[doc = " quantity fence resolution mode. The default implementation forwards"]
    #[doc = " explicit fences to the existing methods and refuses auto-resolution."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A commit refusal; nothing was applied."]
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

    #[doc = " Commit an action turn [`crate::action_commit::v2_commit::check_v2_commit`]"]
    #[doc = " admitted, holding every claim fence of `admitted` in the commit's own"]
    #[doc = " transaction. The default holds no fence, so it refuses any."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A commit refusal; nothing was applied."]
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
        self.commit_action_with_quantity_mode(commit, stamp, references, quantity)
    }

    #[doc = " Commit a v2 action turn that replaces owned rows: the one-use `proof`"]
    #[doc = " admits exactly its prepared child writes and collection links, and"]
    #[doc = " every claim fence of `admitted` is held as [`Self::commit_v2`] holds"]
    #[doc = " it, with the turn's `references` lineage. The default holds no fence"]
    #[doc = " and records no lineage, so it refuses either."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A commit refusal; nothing was applied."]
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
        self.commit_owned_rows(commit, proof)
    }

    #[doc = " **perform**: execute the oldest pending command idempotently, or `None` when empty."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The host's failure; the command stays pending."]
    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error>;

    #[doc = " **observe**: the oldest pending external observation, or `None`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The host's failure."]
    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error>;

    #[doc = " **clock**: the earliest due pending timer (ties by id), or `None`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The host's failure."]
    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error>;

    #[doc = " The ordering commit touching `key` joins (default: cell-wide)."]
    fn serialize_by(&self, _key: &FactKey) -> SerializationLane {
        SerializationLane::Cell
    }

    #[doc = " Pushes an accepted commit to live subscribers after `commit` succeeds."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The host's failure; the commit itself stands."]
    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), Self::Error>;
}
