//! L1 constitution contracts.
//!
//! The kernel value types behind three constitution laws:
//!
//! - **C2** time roles ([`ObservationTimeRoles`]): an observation's phenomenon
//!   time (an instant or a [`PhenomenonInterval`]), its result time and the
//!   deciding party's knowledge frontier stay separate. Nothing orders them
//!   against each other: a forecast's phenomenon time may lie after both.
//! - **C3** attribution ([`CommitAttribution`]): the authenticated principal,
//!   its acting session and the accountable delegator stay distinct, and only a
//!   [`VerifiedDelegation`] chain is recordable.
//! - **C4** relative knowledge ([`EvidenceRef`]): foreign evidence is bound to
//!   its issuer, source version, content digest and the local frontier at
//!   which it was accepted.
//!
//! Every type is plain data and performs no IO. Each invariant is enforced by
//! the constructor and again on decode (through a closed wire form), so a value
//! that violates it cannot be built from Rust or from JSON. Every optional
//! member is omitted when absent, never encoded as `null`, and a present
//! `null` is refused.

use norn_authz::{ActorKind, Delegation, VerifiedPrincipal};
use norn_ir::function::Digest;
use serde::{Deserialize, Serialize};

use crate::action_commit::validate_accountable_person;
use crate::observations::LogicalTime;

/// Why a constitution value was refused. Nothing is constructed on any
/// variant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConstitutionError {
    /// C2: a phenomenon interval must not end before it starts.
    #[error("phenomenon interval starts at {start:?} after it ends at {end:?}")]
    ImproperInterval {
        /// The refused start.
        start: LogicalTime,
        /// The refused end.
        end: LogicalTime,
    },
    /// C3: only a verified delegation chain is recordable. Today only a
    /// direct principal verifies; a presented Biscuit token is denied by the
    /// PDP and so never attributes a commit.
    #[error("delegation chain is not verified")]
    UnverifiedDelegation,
    /// C3: the actor kind is outside the closed set.
    #[error("unknown actor kind {0:?}")]
    UnknownActorKind(String),
    /// C3: the accountable delegator is not a valid authenticated
    /// accountable-person identifier ([`validate_accountable_person`]).
    #[error("accountable delegator is not a valid accountable-person identifier")]
    InvalidAccountableDelegator,
    /// C4: evidence must name its issuer.
    #[error("evidence issuer is empty")]
    EmptyIssuer,
    /// C4: evidence must name the issuer's source version.
    #[error("evidence source version is empty")]
    EmptySourceVersion,
    /// C4: the evidence digest is not `sha256:<64 lower-case hex>`.
    #[error("evidence digest {0:?} is not sha256:<64 lower-case hex>")]
    MalformedDigest(String),
}

/// Decode a member that may be omitted but must not be an explicit `null`.
///
/// Used with `#[serde(default, deserialize_with = "present_non_null")]`.
pub(crate) fn present_non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

// ---------------------------------------------------------------------------
// C2: observation time roles
// ---------------------------------------------------------------------------

/// A closed phenomenon interval `[start, end]` with `start <= end` (C2).
///
/// A zero-length interval (`start == end`) is allowed; an interval that ends
/// before it starts is refused by [`PhenomenonInterval::new`] and on decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "PhenomenonIntervalWire", into = "PhenomenonIntervalWire")]
pub struct PhenomenonInterval {
    start: LogicalTime,
    end: LogicalTime,
}

impl PhenomenonInterval {
    /// The interval from `start` to `end`.
    ///
    /// # Errors
    ///
    /// [`ConstitutionError::ImproperInterval`] when `start > end`.
    pub fn new(start: LogicalTime, end: LogicalTime) -> Result<Self, ConstitutionError> {
        if start > end {
            return Err(ConstitutionError::ImproperInterval { start, end });
        }
        Ok(Self { start, end })
    }

    /// The start instant.
    #[must_use]
    pub const fn start(self) -> LogicalTime {
        self.start
    }

    /// The end instant (never before [`Self::start`]).
    #[must_use]
    pub const fn end(self) -> LogicalTime {
        self.end
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PhenomenonIntervalWire {
    start: LogicalTime,
    end: LogicalTime,
}

impl TryFrom<PhenomenonIntervalWire> for PhenomenonInterval {
    type Error = ConstitutionError;

    fn try_from(wire: PhenomenonIntervalWire) -> Result<Self, Self::Error> {
        Self::new(wire.start, wire.end)
    }
}

impl From<PhenomenonInterval> for PhenomenonIntervalWire {
    fn from(interval: PhenomenonInterval) -> Self {
        Self {
            start: interval.start,
            end: interval.end,
        }
    }
}

/// When the observed phenomenon held (C2): an instant or an interval. It may
/// lie in the future (a forecast target).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PhenomenonTime {
    /// The phenomenon held at one instant.
    Instant(LogicalTime),
    /// The phenomenon held over a closed interval.
    Interval(PhenomenonInterval),
}

/// The three time roles of one observation (C2), kept separate.
///
/// No order between the roles is imposed: a forecast's phenomenon time may lie
/// after its result time and after the knowledge frontier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObservationTimeRoles {
    /// When the observed phenomenon held.
    pub phenomenon: PhenomenonTime,
    /// When the observation's result was produced by its source.
    pub result: LogicalTime,
    /// The deciding party's knowledge frontier: when this cell came to know
    /// the result.
    pub knowledge_frontier: LogicalTime,
}

impl ObservationTimeRoles {
    /// The three roles of one observation.
    #[must_use]
    pub const fn new(
        phenomenon: PhenomenonTime,
        result: LogicalTime,
        knowledge_frontier: LogicalTime,
    ) -> Self {
        Self {
            phenomenon,
            result,
            knowledge_frontier,
        }
    }
}

// ---------------------------------------------------------------------------
// C3: attribution with the verified delegation chain
// ---------------------------------------------------------------------------

/// A delegation chain the authorization boundary verified (C3).
///
/// Only [`VerifiedDelegation::Direct`] exists: `norn-authz` verifies no
/// delegated token yet (its PDP denies every presented Biscuit), so no
/// delegated chain can be verified and none is representable. The attenuated
/// chain of lands as a further variant once `norn-authz` admits it; the
/// tagged encoding keeps today's bytes unchanged when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerifiedDelegation {
    /// The principal acted directly; no delegated grant is involved.
    Direct,
}

impl TryFrom<&Delegation> for VerifiedDelegation {
    type Error = ConstitutionError;

    /// The verified form of an authorization request's delegation slot.
    fn try_from(delegation: &Delegation) -> Result<Self, Self::Error> {
        match delegation {
            Delegation::Direct => Ok(Self::Direct),
            Delegation::Biscuit(_) => Err(ConstitutionError::UnverifiedDelegation),
        }
    }
}

/// Who a commit is attributed to (C3): the authenticated principal, its acting
/// session, the accountable delegator and the verified delegation chain, kept
/// as distinct members.
///
/// [`CommitAttribution::verified`] is the only constructor; it takes the
/// authentication boundary's [`VerifiedPrincipal`] and a [`VerifiedDelegation`]
/// (obtained from a request's [`Delegation`] slot, which refuses an unverified
/// chain). Decoding re-checks the same invariants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "CommitAttributionWire", into = "CommitAttributionWire")]
pub struct CommitAttribution {
    principal: String,
    actor_kind: ActorKind,
    acting_session: Option<String>,
    accountable_delegator: Option<String>,
    delegation: VerifiedDelegation,
}

impl CommitAttribution {
    /// Attribute a commit to `principal` acting through `delegation`.
    ///
    /// `accountable_delegator` is the accountable person the authentication
    /// boundary established for the act (for a direct chain, the person the
    /// issuer named for the principal); `None` when it names none.
    ///
    /// # Errors
    ///
    /// [`ConstitutionError::InvalidAccountableDelegator`] for a malformed
    /// accountable-person identifier.
    pub fn verified(
        principal: &VerifiedPrincipal,
        delegation: VerifiedDelegation,
        accountable_delegator: Option<&str>,
    ) -> Result<Self, ConstitutionError> {
        let accountable_delegator = checked_accountable(accountable_delegator)?;
        Ok(Self {
            principal: principal.subject().to_owned(),
            actor_kind: principal.kind(),
            acting_session: principal.input().agent_session_id.clone(),
            accountable_delegator,
            delegation,
        })
    }

    /// The authenticated principal's subject id.
    #[must_use]
    pub fn principal(&self) -> &str {
        &self.principal
    }

    /// The authenticated principal's actor kind.
    #[must_use]
    pub const fn actor_kind(&self) -> ActorKind {
        self.actor_kind
    }

    /// The agent session the principal acted in, when it acted in one.
    #[must_use]
    pub fn acting_session(&self) -> Option<&str> {
        self.acting_session.as_deref()
    }

    /// The accountable person who answers for the act, when one was named.
    #[must_use]
    pub fn accountable_delegator(&self) -> Option<&str> {
        self.accountable_delegator.as_deref()
    }

    /// The verified delegation chain.
    #[must_use]
    pub const fn delegation(&self) -> VerifiedDelegation {
        self.delegation
    }
}

/// Read-only structural projection of [`CommitAttribution`] for L1 constitution
/// generation (C3). Destructuring [`CommitAttribution`] in [`From`] locks every
/// field at compile time without weakening [`CommitAttribution::verified`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitAttributionProjection {
    /// The authenticated principal's subject id.
    pub principal: String,
    /// The authenticated principal's actor kind.
    pub actor_kind: ActorKind,
    /// The agent session the principal acted in, when present.
    pub acting_session: Option<String>,
    /// The accountable person who answers for the act, when named.
    pub accountable_delegator: Option<String>,
    /// The verified delegation chain.
    pub delegation: VerifiedDelegation,
}

impl From<&CommitAttribution> for CommitAttributionProjection {
    fn from(value: &CommitAttribution) -> Self {
        let CommitAttribution {
            principal,
            actor_kind,
            acting_session,
            accountable_delegator,
            delegation,
        } = value;
        Self {
            principal: principal.clone(),
            actor_kind: *actor_kind,
            acting_session: acting_session.clone(),
            accountable_delegator: accountable_delegator.clone(),
            delegation: *delegation,
        }
    }
}

fn checked_accountable(person: Option<&str>) -> Result<Option<String>, ConstitutionError> {
    match person {
        None => Ok(None),
        Some(person) => validate_accountable_person(Some(person))
            .map(|valid| Some(valid.to_owned()))
            .ok_or(ConstitutionError::InvalidAccountableDelegator),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommitAttributionWire {
    principal: String,
    actor_kind: String,
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    acting_session: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    accountable_delegator: Option<String>,
    delegation: VerifiedDelegation,
}

impl TryFrom<CommitAttributionWire> for CommitAttribution {
    type Error = ConstitutionError;

    fn try_from(wire: CommitAttributionWire) -> Result<Self, Self::Error> {
        let Some(actor_kind) = ActorKind::parse(&wire.actor_kind) else {
            return Err(ConstitutionError::UnknownActorKind(wire.actor_kind));
        };
        let accountable_delegator = checked_accountable(wire.accountable_delegator.as_deref())?;
        Ok(Self {
            principal: wire.principal,
            actor_kind,
            acting_session: wire.acting_session,
            accountable_delegator,
            delegation: wire.delegation,
        })
    }
}

impl From<CommitAttribution> for CommitAttributionWire {
    fn from(attribution: CommitAttribution) -> Self {
        Self {
            principal: attribution.principal,
            actor_kind: attribution.actor_kind.as_str().to_owned(),
            acting_session: attribution.acting_session,
            accountable_delegator: attribution.accountable_delegator,
            delegation: attribution.delegation,
        }
    }
}

// ---------------------------------------------------------------------------
// C4: evidence bound to issuer, version and local acceptance frontier
// ---------------------------------------------------------------------------

/// A reference to foreign evidence (C4): bound to its issuer, the issuer's
/// source version, the evidence's content digest and the local knowledge cut
/// at which this cell accepted it.
///
/// [`EvidenceRef::new`] is the only constructor; decoding re-checks the same
/// invariants.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "EvidenceRefWire", into = "EvidenceRefWire")]
pub struct EvidenceRef {
    issuer: String,
    source_version: String,
    digest: Digest,
    accepted_at: LogicalTime,
}

impl EvidenceRef {
    /// Evidence `digest` from `issuer` at `source_version`, accepted locally
    /// at `accepted_at`.
    ///
    /// # Errors
    ///
    /// [`ConstitutionError::EmptyIssuer`], [`ConstitutionError::EmptySourceVersion`]
    /// or [`ConstitutionError::MalformedDigest`].
    pub fn new(
        issuer: impl Into<String>,
        source_version: impl Into<String>,
        digest: Digest,
        accepted_at: LogicalTime,
    ) -> Result<Self, ConstitutionError> {
        let issuer = issuer.into();
        let source_version = source_version.into();
        if issuer.is_empty() {
            return Err(ConstitutionError::EmptyIssuer);
        }
        if source_version.is_empty() {
            return Err(ConstitutionError::EmptySourceVersion);
        }
        if !digest.is_well_formed() {
            return Err(ConstitutionError::MalformedDigest(digest.0));
        }
        Ok(Self {
            issuer,
            source_version,
            digest,
            accepted_at,
        })
    }

    /// The issuer of the evidence.
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The issuer's version of the source the evidence came from.
    #[must_use]
    pub fn source_version(&self) -> &str {
        &self.source_version
    }

    /// The evidence's content digest.
    #[must_use]
    pub const fn digest(&self) -> &Digest {
        &self.digest
    }

    /// The local knowledge cut: when this cell accepted the evidence.
    #[must_use]
    pub const fn accepted_at(&self) -> LogicalTime {
        self.accepted_at
    }
}

/// Read-only structural projection of [`EvidenceRef`] for L1 constitution
/// generation (C4). Destructuring [`EvidenceRef`] in [`From`] locks every field
/// at compile time without weakening [`EvidenceRef::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRefProjection {
    /// The issuer of the evidence.
    pub issuer: String,
    /// The issuer's version of the source the evidence came from.
    pub source_version: String,
    /// The evidence's content digest.
    pub digest: Digest,
    /// The local knowledge cut at which this cell accepted the evidence.
    pub accepted_at: LogicalTime,
}

impl From<&EvidenceRef> for EvidenceRefProjection {
    fn from(value: &EvidenceRef) -> Self {
        let EvidenceRef {
            issuer,
            source_version,
            digest,
            accepted_at,
        } = value;
        Self {
            issuer: issuer.clone(),
            source_version: source_version.clone(),
            digest: digest.clone(),
            accepted_at: *accepted_at,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EvidenceRefWire {
    issuer: String,
    source_version: String,
    digest: Digest,
    accepted_at: LogicalTime,
}

impl TryFrom<EvidenceRefWire> for EvidenceRef {
    type Error = ConstitutionError;

    fn try_from(wire: EvidenceRefWire) -> Result<Self, Self::Error> {
        Self::new(
            wire.issuer,
            wire.source_version,
            wire.digest,
            wire.accepted_at,
        )
    }
}

impl From<EvidenceRef> for EvidenceRefWire {
    fn from(evidence: EvidenceRef) -> Self {
        Self {
            issuer: evidence.issuer,
            source_version: evidence.source_version,
            digest: evidence.digest,
            accepted_at: evidence.accepted_at,
        }
    }
}

#[cfg(test)]
mod tests;
