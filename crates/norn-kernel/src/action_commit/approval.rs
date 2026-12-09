//! AUTH-INDEPENDENT-PERSON: accountable-person identity and the exact
//! prepared intent an approval binds to.
//!
//! An approval is recorded by the host's decision ledger under authenticated
//! principals; the kernel's part is the commit boundary. A call made under an
//! approval carries the digest the approval was granted for, and the kernel
//! commits it only when the commit it is about to hand to the host has that
//! same digest.

use std::collections::BTreeMap;

use norn_ir::canonical::HashProfile;
use norn_ir::quantity_ledger::{QuantityOperation, QuantityRequest};
use serde::Serialize;

use crate::cell_host::{
    BoundedFact, CellCommit, CellHost, CommitError, CommitReceipt, Consumed, DueTimer,
    FactExpectation, FactKey, FactState, FactWrite, JsonObject, LinkKey, LinkReadExpectation,
    LinkReadTarget, LinkState, LinkWrite, Observed, OwnedRowsCommitProof, Performed,
    PredicateActionRead, PredicateObject, PredicateQuery, PredicateReadExpectation,
    SerializationLane,
};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::effect::Effect;
use crate::limits::EnvelopeLimits;
use crate::observations::World;

use super::types::{
    ActionAuthorizer, ActionCall, ActionOutcome, ActionParameterPin, ActionReferenceReads,
    ActionRefusal,
};

/// Maximum UTF-8 byte length of an accountable-person identifier.
const MAX_ACCOUNTABLE_PERSON_BYTES: usize = 256;

const PREPARED_INTENT_DOMAIN: &[u8] = b"norn.action.prepared-intent.v2\0";

fn is_forbidden_identity_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// Validate an authenticated accountable-person identifier fail-closed.
///
/// Returns `None` when absent, empty/whitespace, padded, over-length, containing
/// control/bidi characters, or not Unicode NFC normalized.
#[must_use]
pub fn validate_accountable_person(person: Option<&str>) -> Option<&str> {
    person.filter(|value| {
        !value.is_empty()
            && value.trim() == *value
            && value.len() <= MAX_ACCOUNTABLE_PERSON_BYTES
            && !value.chars().any(is_forbidden_identity_char)
            && norn_ir::canonical::nfc(value) == *value
    })
}

/// Return `true` iff both inputs are valid, canonical, authenticated accountable-person
/// identifiers and refer to two distinct people (`AUTH-INDEPENDENT-PERSON`).
///
/// Missing or malformed identities always fail closed (`false`).
#[must_use]
pub fn independent_accountable_people(first: Option<&str>, second: Option<&str>) -> bool {
    validate_accountable_person(first)
        .zip(validate_accountable_person(second))
        .is_some_and(|(left, right)| left != right)
}

/// Whether a call by `current` matches a record retained for `recorded`.
///
/// A record retained before accountable people were bound names none: its
/// authenticated subject alone identifies the caller, and its bytes stay as
/// they were. A record that names a person matches only that same person, so
/// a retry can never swap who is accountable for a call.
#[must_use]
pub fn retained_person_matches(recorded: Option<&str>, current: Option<&str>) -> bool {
    recorded.is_none_or(|person| current == Some(person))
}

/// The commit an action call is about to hand to its host, as its approval
/// digest binds it: everything that commit changes in the world, and the
/// evidence it was decided on (the versions and memberships it read, which
/// also decide the markings its writes inherit, and the parameters it pinned).
pub(super) struct PreparedCommit<'a> {
    pub(super) target: &'a FactKey,
    pub(super) effective_input: &'a JsonObject,
    /// The call's own idempotency record, which is bookkeeping, not intent.
    pub(super) record: &'a FactKey,
    pub(super) parameter_pins: &'a [ActionParameterPin],
    pub(super) consumes: Option<&'a Consumed>,
    pub(super) reads: &'a [FactExpectation],
    pub(super) link_reads: &'a [LinkReadExpectation],
    pub(super) predicate_reads: &'a [PredicateReadExpectation],
    pub(super) writes: &'a [FactWrite],
    pub(super) links: &'a [LinkWrite],
    pub(super) effects: &'a [Effect<JsonObject, JsonObject>],
    pub(super) quantity: Option<&'a QuantityRequest>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreparedIntentCanonical<'a> {
    action_id: &'a str,
    action_artifact_id: &'a str,
    action_version: &'a str,
    scope: &'a BTreeMap<String, String>,
    world: &'a World,
    turn: &'a str,
    target: &'a FactKey,
    raw_input: &'a JsonObject,
    effective_input: &'a JsonObject,
    parameter_pins: &'a [ActionParameterPin],
    consumes: Option<&'a Consumed>,
    reads: &'a [FactExpectation],
    link_reads: &'a [LinkReadExpectation],
    predicate_reads: &'a [PredicateReadExpectation],
    writes: Vec<&'a FactWrite>,
    links: &'a [LinkWrite],
    effects: &'a [Effect<JsonObject, JsonObject>],
    quantity: Option<QuantityRequest>,
}

/// A reservation's lifetime, not the clock reading it starts from, is what an
/// approval covers: its expiry is bound relative to the committing turn.
fn clock_relative(request: &QuantityRequest, call: &ActionCall<'_>) -> QuantityRequest {
    let mut request = request.clone();
    if let QuantityOperation::Reserve { expires_at, .. } = &mut request.operation {
        *expires_at = expires_at.saturating_sub(call.turn.now.as_millis());
    }
    request
}

fn prepared_intent_digest<X>(
    call: &ActionCall<'_>,
    commit: &PreparedCommit<'_>,
) -> Result<String, ActionRefusal<X>> {
    let canonical = PreparedIntentCanonical {
        action_id: &call.action.action_id,
        action_artifact_id: call.action_artifact_id,
        action_version: call.action_version,
        scope: &call.scope,
        world: &call.turn.world,
        turn: &call.turn.id,
        target: commit.target,
        raw_input: &call.input,
        effective_input: commit.effective_input,
        parameter_pins: commit.parameter_pins,
        consumes: commit.consumes,
        reads: commit.reads,
        link_reads: commit.link_reads,
        predicate_reads: commit.predicate_reads,
        writes: commit
            .writes
            .iter()
            .filter(|write| write.key != *commit.record)
            .collect(),
        links: commit.links,
        effects: commit.effects,
        quantity: commit.quantity.map(|request| clock_relative(request, call)),
    };
    let exact = norn_ir::canonical::canonical_json_exact_of(&canonical).map_err(|error| {
        ActionRefusal::Decision(DecisionRefusal::InvalidOutput {
            reason: format!("failed to compute prepared intent digest: {error}"),
        })
    })?;
    let hex = HashProfile::Norn1.hash_canonical_bytes(&[PREPARED_INTENT_DOMAIN, &exact].concat());
    Ok(format!("sha256:{hex}"))
}

/// What preparing a call without committing it found
/// ([`prepare_action_intent`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Prepared {
    /// The call reaches its commit point: the commit it would make.
    Commit(PreparedIntent),
    /// The same call already committed: its replay, which commits nothing.
    Replayed(Box<ActionOutcome>),
}

/// The commit a call would make now, as an approval of it is granted for.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedIntent {
    /// Its prepared-intent digest, which the approved commit must match.
    pub digest: String,
    /// Its fact writes, the call's own record included.
    pub writes: Vec<FactWrite>,
}

/// Bind `commit` to the call's approval, or capture its digest for
/// [`prepare_action_intent`]. A call without either commits as prepared.
///
/// # Errors
/// [`ActionRefusal::ApprovedIntentChanged`] when the commit is not the one
/// the call's approval was granted for.
pub(super) fn bind_approved_intent<X>(
    call: &ActionCall<'_>,
    commit: &PreparedCommit<'_>,
    capture: Option<&mut Option<PreparedIntent>>,
) -> Result<(), ActionRefusal<X>> {
    if capture.is_none() && call.approved_intent.is_none() {
        return Ok(());
    }
    if call.approved_intent.is_some() && super::post_slice::action_reads_clock(call.action) {
        return Err(ActionRefusal::UnsupportedEffect {
            action_id: call.action.action_id.clone(),
        });
    }
    let digest = prepared_intent_digest(call, commit)?;
    if let Some(slot) = capture {
        *slot = Some(PreparedIntent {
            digest,
            writes: commit.writes.to_vec(),
        });
        return Err(ActionRefusal::TargetNotFound);
    }
    if call.approved_intent.as_deref() == Some(digest.as_str()) {
        Ok(())
    } else {
        Err(ActionRefusal::ApprovedIntentChanged)
    }
}

/// What a v2 call handed to [`CellHost::commit_v2`]: everything its commit
/// changes and every version and claim it was decided on.
struct V2Intent {
    reads: Vec<FactExpectation>,
    link_reads: Vec<LinkReadExpectation>,
    predicate_reads: Vec<PredicateReadExpectation>,
    writes: Vec<FactWrite>,
    links: Vec<LinkWrite>,
}

/// Read-only host adapter that guarantees [`prepare_action_intent`] never
/// mutates storage. A v2 call's commit stops here and is kept as its intent.
struct ReadOnlyIntentHost<'a, H: ?Sized> {
    host: &'a H,
    v2: Option<V2Intent>,
}

impl<H> CellHost for ReadOnlyIntentHost<'_, H>
where
    H: CellHost + ?Sized,
{
    type Event = H::Event;
    type Command = H::Command;
    type Input = H::Input;
    type Error = H::Error;

    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error> {
        self.host.load(key)
    }
    fn supports_reference_reads(&self) -> bool {
        self.host.supports_reference_reads()
    }
    fn supports_projected_read(
        &self,
        object_type: &norn_ir::ObjectTypeName,
        properties: &[&str],
    ) -> bool {
        self.host.supports_projected_read(object_type, properties)
    }
    fn load_reference(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        self.host.load_reference(key, max_bytes)
    }
    fn load_projected(
        &self,
        key: &FactKey,
        properties: &[&str],
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        self.host.load_projected(key, properties, max_bytes)
    }
    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        self.host.load_bounded(key, max_bytes)
    }
    fn resolve_accepted_receipt(
        &self,
        reference: &crate::receipt_binding::ReceiptReference,
        manifest: &norn_ir::function::Digest,
    ) -> Result<
        Option<crate::receipt_binding::ReceiptBinding<JsonObject>>,
        crate::receipt_binding::ReceiptBindingError<Self::Error>,
    > {
        self.host.resolve_accepted_receipt(reference, manifest)
    }
    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Self::Error> {
        self.host.load_link(key)
    }
    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        self.host
            .read_link_targets(source, link, max_targets, max_key_bytes)
    }
    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, Self::Error> {
        self.host.read_predicate(predicate, max_members, max_bytes)
    }
    fn read_predicate_for_action(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
        authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Result<PredicateActionRead, Self::Error> {
        self.host
            .read_predicate_for_action(predicate, max_members, max_bytes, authorize)
    }
    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: crate::FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, Self::Error> {
        self.host.fact_property_markings(key, version, properties)
    }
    fn link_markings(
        &self,
        key: &crate::LinkKey,
    ) -> Result<crate::cell_host::LinkMarkingsLookup, Self::Error> {
        self.host.link_markings(key)
    }
    fn supports_v2_commit(&self) -> bool {
        self.host.supports_v2_commit()
    }
    fn commit(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        Err(CommitError::ObservationAuthorization)
    }
    fn commit_v2(
        &mut self,
        commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        admitted: &super::v2_commit::V2Admitted,
        _stamp: Option<crate::CreatorStampProof>,
        _references: Option<ActionReferenceReads>,
        _quantity: Option<(&QuantityRequest, &str, crate::cell_host::QuantityFenceMode)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        let mut reads = commit.reads;
        reads.extend(admitted.fences.iter().map(|fence| FactExpectation {
            key: FactKey::new(
                fence.claim.object_type.as_str(),
                fence.claim.object_id.clone(),
            ),
            expected: crate::FactVersion(fence.expected_version),
        }));
        self.v2 = Some(V2Intent {
            reads,
            link_reads: commit.link_reads,
            predicate_reads: commit.predicate_reads,
            writes: commit.writes,
            links: commit.links,
        });
        Err(CommitError::ObservationAuthorization)
    }
    fn commit_action_quantity(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _requests: &[norn_ir::quantity_ledger::QuantityRequest],
        _idempotency_key: &str,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        Err(CommitError::ObservationAuthorization)
    }
    fn commit_action_references(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _proof: ActionReferenceReads,
        _quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        Err(CommitError::ObservationAuthorization)
    }
    fn commit_owned_rows(
        &mut self,
        _commit: CellCommit<Self::Event, Self::Command, Self::Input>,
        _proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        Err(CommitError::ObservationAuthorization)
    }
    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error> {
        Ok(None)
    }
    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error> {
        Ok(None)
    }
    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error> {
        Ok(None)
    }
    fn serialize_by(&self, key: &FactKey) -> SerializationLane {
        self.host.serialize_by(key)
    }
    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// What `call` would do now, without mutating `host`: the commit it would
/// make, which an approval of the call is granted for and bound to at commit,
/// or the replay of the same call already committed.
///
/// # Errors
///
/// Returns any [`ActionRefusal`] raised by scope, input, authorization, slice,
/// precondition, or effect preparation checks.
pub fn prepare_action_intent<H>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
) -> Result<Prepared, ActionRefusal<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let mut readonly = ReadOnlyIntentHost { host, v2: None };
    let mut captured = None;
    let outcome = super::commit_action_inner(
        &mut readonly,
        catalog,
        call,
        authorizer,
        None,
        super::types::EnvelopePolicy {
            limits: &EnvelopeLimits::V1,
            meter: None,
            capture: Some(&mut captured),
        },
    );
    let v2 = readonly
        .v2
        .take()
        .filter(|_| super::v2_exec::declares_v2(call));
    if captured.is_none()
        && let Some(intent) = &v2
    {
        return v2_intent(call, intent).map(Prepared::Commit);
    }
    match (captured, outcome) {
        (Some(intent), _) => Ok(Prepared::Commit(intent)),
        (None, Ok(replayed)) => Ok(Prepared::Replayed(Box::new(replayed))),
        (None, Err(refusal)) => Err(refusal),
    }
}

/// The prepared intent of a v2 call's commit, digested as a v1 commit is:
/// its writes (the call record aside), links, and the versions and claims it
/// was decided on. The trigger is the first object it writes.
fn v2_intent<X>(
    call: &ActionCall<'_>,
    intent: &V2Intent,
) -> Result<PreparedIntent, ActionRefusal<X>> {
    let record = FactKey::new(
        super::types::ACTION_CALL_TYPE,
        format!("{}/{}", call.action.action_id, call.idempotency_key),
    );
    let target = intent
        .writes
        .iter()
        .map(|write| &write.key)
        .find(|key| **key != record)
        .unwrap_or(&record);
    let commit = PreparedCommit {
        target,
        effective_input: &call.input,
        record: &record,
        parameter_pins: &[],
        consumes: None,
        reads: &intent.reads,
        link_reads: &intent.link_reads,
        predicate_reads: &intent.predicate_reads,
        writes: &intent.writes,
        links: &intent.links,
        effects: &[],
        quantity: None,
    };
    Ok(PreparedIntent {
        digest: prepared_intent_digest(call, &commit)?,
        writes: intent.writes.clone(),
    })
}

/// APPROVAL-INTENT-1 for a v2 call: the commit it is about to make is
/// prepared read-only first and must be the one its approval was granted
/// for. The commit then runs under the same exclusive host borrow, so
/// nothing it reads can move in between. A call without an approval, or a
/// v1 call (bound inside its own commit), passes.
///
/// # Errors
/// [`ActionRefusal::ApprovedIntentChanged`] when the prepared commit differs
/// from the approved one; the call's own refusal when it cannot be prepared.
pub(super) fn check_approved_v2<H>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
) -> Result<(), ActionRefusal<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let Some(approved) = call.approved_intent.as_deref() else {
        return Ok(());
    };
    if !super::v2_exec::declares_v2(call) {
        return Ok(());
    }
    match prepare_action_intent(host, catalog, call, authorizer)? {
        Prepared::Replayed(_) => Ok(()),
        Prepared::Commit(intent) if intent.digest == approved => Ok(()),
        Prepared::Commit(_) => Err(ActionRefusal::ApprovedIntentChanged),
    }
}
