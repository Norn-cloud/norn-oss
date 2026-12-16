#![doc = " AUTH-INDEPENDENT-PERSON: accountable-person identity and the exact"]
#![doc = " prepared intent an approval binds to."]

use std::collections::BTreeMap;

use norn_ir::canonical::HashProfile;
use norn_ir::quantity_ledger::{QuantityOperation, QuantityRequest};
use serde::Serialize;

use crate::cell_host::{
    Consumed, FactExpectation, FactKey, FactWrite, JsonObject, LinkReadExpectation, LinkWrite,
    PredicateReadExpectation,
};
use crate::decision_commit::DecisionRefusal;
use crate::effect::Effect;
use crate::observations::World;

use super::types::{ActionCall, ActionOutcome, ActionParameterPin, ActionRefusal};

#[doc = " Maximum UTF-8 byte length of an accountable-person identifier."]
const MAX_ACCOUNTABLE_PERSON_BYTES: usize = 256;

const PREPARED_INTENT_DOMAIN: &[u8] = b"norn.action.prepared-intent.v2\0";

fn is_forbidden_identity_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

#[doc = " Validate an authenticated accountable-person identifier fail-closed."]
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

#[doc = " Return `true` iff both inputs are valid, canonical, authenticated accountable-person"]
#[doc = " identifiers and refer to two distinct people (`AUTH-INDEPENDENT-PERSON`)."]
#[must_use]
pub fn independent_accountable_people(first: Option<&str>, second: Option<&str>) -> bool {
    validate_accountable_person(first)
        .zip(validate_accountable_person(second))
        .is_some_and(|(left, right)| left != right)
}

#[doc = " Whether a call by `current` matches a record retained for `recorded`."]
#[must_use]
pub fn retained_person_matches(recorded: Option<&str>, current: Option<&str>) -> bool {
    recorded.is_none_or(|person| current == Some(person))
}

#[doc = " The commit an action call is about to hand to its host, as its approval"]
#[doc = " digest binds it."]
pub(super) struct PreparedCommit<'a> {
    pub(super) target: &'a FactKey,
    pub(super) effective_input: &'a JsonObject,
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

#[doc = " What preparing a call without committing it found."]
#[derive(Debug, Clone, PartialEq)]
pub enum Prepared {
    #[doc = " The call reaches its commit point: the commit it would make."]
    Commit(PreparedIntent),
    #[doc = " The same call already committed: its replay, which commits nothing."]
    Replayed(Box<ActionOutcome>),
}

#[doc = " The commit a call would make now, as an approval of it is granted for."]
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedIntent {
    #[doc = " Its prepared-intent digest, which the approved commit must match."]
    pub digest: String,
    #[doc = " Its fact writes, the call's own record included."]
    pub writes: Vec<FactWrite>,
}

#[doc = " Bind `commit` to the call's approval, or capture its digest."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " [`ActionRefusal::ApprovedIntentChanged`] when the commit is not the one"]
#[doc = " the call's approval was granted for."]
pub(super) fn bind_approved_intent<X>(
    call: &ActionCall<'_>,
    commit: &PreparedCommit<'_>,
    capture: Option<&mut Option<PreparedIntent>>,
) -> Result<(), ActionRefusal<X>> {
    if capture.is_none() && call.approved_intent.is_none() {
        return Ok(());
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
