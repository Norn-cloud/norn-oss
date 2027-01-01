use std::collections::BTreeSet;
use std::marker::PhantomData;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::{Date, Value};
use norn_ir::canonical::CanonicalJsonError;
use norn_ir::function::Digest;
use norn_ir::v2::claims::ClaimDelta;
use norn_ir::v2::label::LabelSet;
use norn_ir::{ObjectTypeName, TraceContext};

use super::super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionRefusal,
};
use super::super::v2_claims::claim_delta_digest;
use super::super::v2_commit::replay_core::{
    CallRequest, GeneratedCall, NamedCall, ReplaySlot, StoredCall, V2ReplayDecision,
    classify_replay_slot, decide_v2_replay,
};
use super::super::v2_commit::{V2Stop, call_identity, delta_claim, trace_identity};
use super::bind::{self, Gate};
use super::confidential::{self, Opening, OutcomeClearance};
use super::rules::{ActionDecl, Guard, RefusalDecl, V2Policy};
use super::{Bound, Refused, authority, denied, stopped};
use crate::cell_host::{
    CellHost, CommitError, FactKey, FactMutation, FactState, FactVersion, FactWrite, JsonObject,
};

pub struct Attempt<'id>(PhantomData<&'id ()>);

pub fn attempt<R>(body: impl for<'id> FnOnce(Attempt<'id>) -> R) -> R {
    body(Attempt(PhantomData))
}

pub struct CallSlot {
    action_id: String,
    key: FactKey,
}

impl CallSlot {
    #[must_use]
    pub fn of(action_id: &str, idempotency_key: &str) -> Self {
        Self {
            action_id: action_id.to_owned(),
            key: FactKey::new(ACTION_CALL_TYPE, format!("{action_id}/{idempotency_key}")),
        }
    }

    #[must_use]
    pub const fn key(&self) -> &FactKey {
        &self.key
    }

    fn vacant<'id>(&self, _attempt: Attempt<'id>, form: Form) -> VacantSlot<'id> {
        VacantSlot {
            slot: Self {
                action_id: self.action_id.clone(),
                key: self.key.clone(),
            },
            form,
            attempt: PhantomData,
        }
    }

    pub fn read<'id, H: CellHost + ?Sized>(
        &self,
        attempt: Attempt<'id>,
        host: &H,
    ) -> Result<ReadSlot<'_, 'id>, V2Stop<H::Error>> {
        let state = host.load(&self.key).map_err(V2Stop::Host)?;
        if matches!(recorded_call(&state), Recorded::Unreadable) {
            return Err(V2Stop::ReplayMismatch);
        }
        Ok(ReadSlot {
            slot: self,
            state,
            attempt,
        })
    }
}

pub struct ReadSlot<'s, 'id> {
    slot: &'s CallSlot,
    state: FactState,
    attempt: Attempt<'id>,
}

impl<'id> ReadSlot<'_, 'id> {
    pub fn resolve<H: CellHost + ?Sized>(
        self,
        host: &H,
        record: &ActionCallRecord,
        delta: &ClaimDelta,
        as_named: &ClaimDelta,
    ) -> Result<VacantSlot<'id>, V2Stop<H::Error>> {
        if !host.supports_v2_commit() {
            return Err(V2Stop::Unwired);
        }
        let older = earlier_form(&self.state, delta, as_named)
            .map_err(|_err| V2Stop::DeltaDigestUnbound)?;
        let asked = Asked::Named {
            record,
            delta,
            earlier: older.as_ref(),
        };
        match decide(&self.state, &asked) {
            V2ReplayDecision::Fresh => Ok(self.slot.vacant(self.attempt, Form::Named)),
            V2ReplayDecision::Replayed(_) => Err(V2Stop::Replayed),
            V2ReplayDecision::ReplayMismatch => Err(V2Stop::ReplayMismatch),
            V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),
        }
    }
}

pub(super) fn earlier_form(
    recorded: &FactState,
    delta: &ClaimDelta,
    as_named: &ClaimDelta,
) -> Result<Option<Digest>, CanonicalJsonError> {
    if !recorded.exists() || as_named == delta {
        return Ok(None);
    }
    claim_delta_digest(as_named).map(Some)
}

#[derive(Clone, Copy)]
enum Form {
    Named,
    Generated,
}

pub struct VacantSlot<'id> {
    slot: CallSlot,
    form: Form,
    attempt: PhantomData<&'id ()>,
}

impl VacantSlot<'_> {
    pub(in crate::action_commit) const fn key(&self) -> &FactKey {
        &self.slot.key
    }

    pub(in crate::action_commit) fn holds(&self, record: &ActionCallRecord) -> bool {
        self.slot.action_id == record.action_id
    }

    pub(super) fn first_write(&self, record: &ActionCallRecord) -> FactWrite {
        FactWrite {
            key: self.slot.key.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: record.to_values(),
            },
        }
    }
}

#[cfg(test)]
impl VacantSlot<'_> {
    pub(in crate::action_commit) fn generated(self) -> Self {
        Self {
            form: Form::Generated,
            ..self
        }
    }
}

enum Recorded {
    Empty,
    Unreadable,
    Record(Box<ActionCallRecord>),
}

fn recorded_call(state: &FactState) -> Recorded {
    match classify_replay_slot(state.version.0, state.exists()) {
        ReplaySlot::Empty => Recorded::Empty,
        ReplaySlot::Unreadable => Recorded::Unreadable,
        ReplaySlot::Present => state
            .values
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .map_or(Recorded::Unreadable, |record| {
                Recorded::Record(Box::new(record))
            }),
    }
}

pub(super) fn holds_the_same_request(state: &FactState, call: &ActionCall<'_>) -> bool {
    match recorded_call(state) {
        Recorded::Record(record) => record.actor == call.actor && record.input == call.input,
        Recorded::Empty | Recorded::Unreadable => false,
    }
}

#[derive(Clone, Copy)]
enum Asked<'a> {
    Named {
        record: &'a ActionCallRecord,
        delta: &'a ClaimDelta,
        earlier: Option<&'a Digest>,
    },
    Generated {
        action_id: &'a str,
        trigger_type: &'a ObjectTypeName,
        fixed_trigger: Option<&'a FactKey>,
        actor: &'a str,
        trace: Option<&'a TraceContext>,
        input: &'a JsonObject,
    },
}

impl<'a> Asked<'a> {
    const fn input(&self) -> &JsonObject {
        match self {
            Self::Named { record, .. } => &record.input,
            Self::Generated { input, .. } => input,
        }
    }

    fn generated(
        call: &'a ActionCall<'_>,
        trigger_type: &'a ObjectTypeName,
        fixed_trigger: Option<&'a FactKey>,
    ) -> Self {
        Self::Generated {
            action_id: &call.action.action_id,
            trigger_type,
            fixed_trigger,
            actor: &call.actor,
            trace: call.trace.as_ref(),
            input: &call.input,
        }
    }
}

fn exact_text(input: &JsonObject) -> Option<String> {
    let bytes = norn_ir::canonical::canonical_json_exact_of(input).ok()?;
    String::from_utf8(bytes).ok()
}

fn decide(state: &FactState, asked: &Asked<'_>) -> V2ReplayDecision<ActionCallRecord> {
    let recorded = recorded_call(state);
    let texts;
    let stored = match &recorded {
        Recorded::Empty => StoredCall::Empty,
        Recorded::Unreadable => StoredCall::Unreadable,
        Recorded::Record(record) => {
            texts = (exact_text(&record.input), exact_text(asked.input()));
            match &texts {
                (Some(kept), Some(incoming)) => StoredCall::Present {
                    record: record.as_ref(),
                    identity: call_identity(record),
                    effect_kind: record.effect_kind(),
                    payloads: (kept, incoming),
                },
                (None, _) | (_, None) => StoredCall::Unreadable,
            }
        }
    };
    let digest;
    let request = match *asked {
        Asked::Named {
            record,
            delta,
            earlier,
        } => {
            digest = claim_delta_digest(delta).ok();
            let (computed, delta) = delta_claim(delta, digest.as_ref());
            CallRequest::Named(NamedCall {
                identity: call_identity(record),
                computed,
                delta,
                earlier: earlier.map(norn_ir::function::Digest::as_str),
            })
        }
        Asked::Generated {
            action_id,
            trigger_type,
            fixed_trigger,
            actor,
            trace,
            ..
        } => CallRequest::Generated(GeneratedCall {
            action_id,
            object_type: trigger_type.as_str(),
            fixed_object: fixed_trigger.map(|key| (key.object_type.as_str(), key.key.as_str())),
            actor,
            trace: trace.map(trace_identity),
        }),
    };
    match decide_v2_replay(&request, stored) {
        V2ReplayDecision::Fresh => V2ReplayDecision::Fresh,
        V2ReplayDecision::Replayed(record) => V2ReplayDecision::Replayed(record.clone()),
        V2ReplayDecision::ReplayMismatch => V2ReplayDecision::ReplayMismatch,
        V2ReplayDecision::DeltaDigestUnbound => V2ReplayDecision::DeltaDigestUnbound,
    }
}

fn found<X>(
    state: &FactState,
    asked: &Asked<'_>,
    call: &ActionCall<'_>,
) -> Result<Option<ActionCallRecord>, Refused<X>> {
    match decide(state, asked) {
        V2ReplayDecision::Fresh => Ok(None),
        V2ReplayDecision::Replayed(record) => Ok(Some(record)),
        V2ReplayDecision::ReplayMismatch => Err(ActionRefusal::IdempotencyConflict {
            key: call.idempotency_key.clone(),
        }),
        V2ReplayDecision::DeltaDigestUnbound => Err(stopped(V2Stop::DeltaDigestUnbound)),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Caller<'a> {
    pub(super) slot: &'a CallSlot,
    pub(super) call: &'a ActionCall<'a>,
    pub(super) authorizer: &'a dyn ActionAuthorizer,
    pub(super) decl: &'a ActionDecl,
    pub(super) opening: Opening<'a>,
    pub(super) refusals: &'a [RefusalDecl],
}

#[derive(Clone, Copy)]
pub(super) struct Request<'a> {
    pub(super) gate: &'a Gate<'a>,
    pub(super) trigger_row: &'a Bound,
}

impl Caller<'_> {
    pub(super) fn authorize_request(
        &self,
        request: &Request<'_>,
        record: &ActionCallRecord,
    ) -> Result<(), String> {
        if self.decl.decision_basis.is_some_and(|basis| {
            !basis.is_count() && basis != norn_ir::v2::decision::DecisionBasis::RecordObservation
        }) && !record.principal_inputs.as_ref().is_some_and(|inputs| {
            self.authorizer
                .verifies_mandate(&self.call.actor, &inputs.values)
        }) {
            return Err(String::new());
        }
        self.authorize(&record.object, request.gate.acted_on(request.trigger_row))
            .map_err(|denial| match denial {
                ActionDenial::Invisible => String::new(),
                ActionDenial::Forbidden { reason } => reason,
            })
    }

    fn authorize_recorded<H: CellHost + ?Sized>(
        &self,
        host: &H,
        record: &ActionCallRecord,
    ) -> Result<(), Refused<H::Error>> {
        let state = host
            .load(&record.object)
            .map_err(super::super::host_failure)?;
        self.authorize(&record.object, state.values.as_ref())
            .map_err(|denial| match denial {
                ActionDenial::Invisible => ActionRefusal::TargetNotFound,
                ActionDenial::Forbidden { reason } => ActionRefusal::PermissionDenied { reason },
            })
    }

    fn authorize(
        &self,
        target: &FactKey,
        target_values: Option<&JsonObject>,
    ) -> Result<(), ActionDenial> {
        self.authorizer.authorize(&ActionAuthzRequest {
            action: self.call.action,
            scope: &self.call.scope,
            actor: &self.call.actor,
            input: &self.call.input,
            target,
            target_values,
        })
    }

    fn project<H: CellHost + ?Sized>(
        &self,
        host: &H,
        record: ActionCallRecord,
        known_version: Option<FactVersion>,
    ) -> Result<ActionOutcome, Refused<H::Error>> {
        confidential::project_replay(
            host,
            &self.slot.key,
            ActionOutcome::Replayed { record },
            self.opening,
            &confidential::outcome_marking_ids(self.decl),
            known_version,
            self.refusals,
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct Holding<'a> {
    pub(super) guards: &'a [Guard],
    pub(super) inputs: &'a std::collections::BTreeMap<String, Value>,
    pub(super) today: Date,
    pub(super) policy: &'a V2Policy,
    pub(super) labels: &'a LabelCatalog,
    pub(super) clearance: &'a LabelSet,
}

pub(super) struct NamedRequest<'a> {
    pub(super) request: Request<'a>,
    pub(super) bound: &'a [Bound],
    pub(super) record: &'a ActionCallRecord,
    pub(super) delta: &'a ClaimDelta,
    pub(super) holding: Holding<'a>,
}

enum Path<'a> {
    Named {
        named: Box<NamedRequest<'a>>,
        version: FactVersion,
    },
    Generated {
        gate: &'a Gate<'a>,
        bound: Vec<Bound>,
    },
    NamedRace,
    GeneratedRace,
    RefusalRace,
}

pub(super) struct PendingRepeat<'a> {
    record: Box<ActionCallRecord>,
    caller: Caller<'a>,
    path: Path<'a>,
}

impl PendingRepeat<'_> {
    pub(super) fn release<H: CellHost + ?Sized>(
        self,
        host: &H,
    ) -> Result<ActionOutcome, Refused<H::Error>> {
        let Self {
            record,
            caller,
            path,
        } = self;
        let known_version = match path {
            Path::Named { named, version } => {
                let holding = named.holding;
                named.request.gate.admit_created(named.bound)?;
                caller
                    .authorize_request(&named.request, named.record)
                    .map_err(denied)?;
                authority::still_holds(
                    host,
                    (caller.decl, holding.guards),
                    (named.bound, holding.inputs, holding.today),
                    (holding.policy, holding.labels, holding.clearance),
                )?;
                Some(version)
            }
            Path::Generated { gate, bound } => {
                gate.admit_created(&bound)?;
                caller.authorize_recorded(host, &record)?;
                None
            }
            Path::GeneratedRace => {
                caller.authorize_recorded(host, &record)?;
                None
            }
            Path::RefusalRace if caller.opening.asked == OutcomeClearance::Uncleared => {
                return Ok(ActionOutcome::Replayed { record: *record });
            }
            Path::NamedRace | Path::RefusalRace => None,
        };
        caller.project(host, *record, known_version)
    }
}

pub(super) enum Resolved<'a, 'id> {
    Vacant(VacantSlot<'id>),
    Repeat(PendingRepeat<'a>),
}

pub(super) fn resolve_named<'a, 'id, H: CellHost + ?Sized>(
    attempt: Attempt<'id>,
    host: &H,
    caller: Caller<'a>,
    named: NamedRequest<'a>,
) -> Result<Resolved<'a, 'id>, Refused<H::Error>> {
    let state = host
        .load(&caller.slot.key)
        .map_err(super::super::host_failure)?;
    let earlier = bind::earlier_claims(&state, named.bound, named.delta)?;
    let asked = Asked::Named {
        record: named.record,
        delta: named.delta,
        earlier: earlier.as_ref(),
    };
    Ok(match found(&state, &asked, caller.call)? {
        None => Resolved::Vacant(caller.slot.vacant(attempt, Form::Named)),
        Some(record) => Resolved::Repeat(PendingRepeat {
            record: Box::new(record),
            caller,
            path: Path::Named {
                named: Box::new(named),
                version: state.version,
            },
        }),
    })
}

pub(super) enum GeneratedSlot<'a, 'id> {
    Vacant(VacantSlot<'id>, Vec<Option<Bound>>),
    Repeat(PendingRepeat<'a>),
}

pub(super) fn resolve_generated<'a, 'id, H: CellHost + ?Sized>(
    attempt: Attempt<'id>,
    host: &H,
    caller: Caller<'a>,
    gate: &'a Gate<'a>,
    (trigger_type, trigger): (&ObjectTypeName, usize),
    slots: Vec<Option<Bound>>,
) -> Result<GeneratedSlot<'a, 'id>, Refused<H::Error>> {
    let state = host
        .load(&caller.slot.key)
        .map_err(super::super::host_failure)?;
    let fixed_trigger = slots
        .get(trigger)
        .and_then(Option::as_ref)
        .map(|row| &row.key);
    let asked = Asked::generated(caller.call, trigger_type, fixed_trigger);
    Ok(match found(&state, &asked, caller.call)? {
        None => GeneratedSlot::Vacant(caller.slot.vacant(attempt, Form::Generated), slots),
        Some(record) => GeneratedSlot::Repeat(PendingRepeat {
            record: Box::new(record),
            caller,
            path: Path::Generated {
                gate,
                bound: slots.into_iter().flatten().collect(),
            },
        }),
    })
}

pub(super) struct Attempted<'a> {
    pub(super) slot: &'a VacantSlot<'a>,
    pub(super) record: &'a ActionCallRecord,
    pub(super) delta: &'a ClaimDelta,
    pub(super) trigger_type: &'a ObjectTypeName,
    pub(super) fixed_trigger: Option<&'a FactKey>,
    pub(super) series_conflict_keys: &'a BTreeSet<FactKey>,
}

pub(super) enum LostRace<'a> {
    Repeat(PendingRepeat<'a>),
    Retry,
    Refuse,
}

fn raced<'a, H: CellHost + ?Sized>(
    host: &H,
    (slot, caller): (&'a VacantSlot<'a>, Caller<'a>),
    asked: &Asked<'_>,
    path: Path<'a>,
    error: &CommitError<H::Error>,
) -> Result<Option<PendingRepeat<'a>>, Refused<H::Error>> {
    if !matches!(
        error,
        CommitError::Conflict { .. } | CommitError::NotPending { .. }
    ) {
        return Ok(None);
    }
    let state = host
        .load(&slot.slot.key)
        .map_err(super::super::host_failure)?;
    let record = found(&state, asked, caller.call)?;
    Ok(record.map(|record| PendingRepeat {
        record: Box::new(record),
        caller: Caller {
            slot: &slot.slot,
            ..caller
        },
        path,
    }))
}

pub(super) fn after_refused_commit<'a, H: CellHost + ?Sized>(
    host: &H,
    caller: Caller<'a>,
    attempted: &Attempted<'a>,
    error: &CommitError<H::Error>,
) -> Result<LostRace<'a>, Refused<H::Error>> {
    let (asked, path) = match attempted.slot.form {
        Form::Named => (
            Asked::Named {
                record: attempted.record,
                delta: attempted.delta,
                earlier: None,
            },
            Path::NamedRace,
        ),
        Form::Generated => (
            Asked::generated(caller.call, attempted.trigger_type, attempted.fixed_trigger),
            Path::GeneratedRace,
        ),
    };
    if let Some(repeat) = raced(host, (attempted.slot, caller), &asked, path, error)? {
        return Ok(LostRace::Repeat(repeat));
    }
    Ok(match (attempted.slot.form, error) {
        (Form::Generated, CommitError::Conflict { key, .. })
            if attempted.series_conflict_keys.contains(key) =>
        {
            LostRace::Retry
        }
        _ => LostRace::Refuse,
    })
}

pub(super) fn after_refused_refusal<'a, H: CellHost + ?Sized>(
    host: &H,
    (slot, caller): (&'a VacantSlot<'a>, Caller<'a>),
    record: &ActionCallRecord,
    delta: &ClaimDelta,
    error: &CommitError<H::Error>,
) -> Result<Option<PendingRepeat<'a>>, Refused<H::Error>> {
    if matches!(slot.form, Form::Generated) {
        return Ok(None);
    }
    let asked = Asked::Named {
        record,
        delta,
        earlier: None,
    };
    raced(host, (slot, caller), &asked, Path::RefusalRace, error)
}

#[cfg(test)]
mod tests {
    use norn_ir::RuntimeValue;
    use norn_ir::canonical::MAX_JSON_NESTING_DEPTH;
    use norn_testkit::assert_hegel;
    use norn_testkit::hegel::{TestCase, generators as gs};

    use norn_ir::ObjectTypeName;
    use norn_ir::v2::claims::ClaimDelta;
    use serde_json::json;

    use super::{ActionCallRecord, Asked, CallSlot, V2ReplayDecision, attempt, decide, exact_text};
    use crate::action_commit::stub::Stub;
    use crate::action_commit::v2_commit::V2Stop;
    use crate::cell_host::{FactState, FactVersion, JsonObject};

    fn pick<T: Clone + Send + Sync + std::fmt::Debug>(tc: &TestCase, choices: &[T]) -> T {
        tc.draw(gs::sampled_from(choices.to_vec()))
    }

    fn value(tc: &TestCase, depth: usize) -> RuntimeValue {
        let shape = tc.draw(gs::integers::<u8>().max_value(if depth == 0 { 3 } else { 5 }));
        match shape {
            0 => RuntimeValue::Null,
            1 => RuntimeValue::Bool(tc.draw(gs::booleans())),
            2 => {
                let number = pick(
                    tc,
                    &[
                        "0",
                        "-0",
                        "0.0",
                        "-0.00",
                        "1",
                        "1.0",
                        "1.00",
                        "10",
                        "0.1",
                        "0.10",
                        "-1",
                        "-1.0",
                        "79228162514264337593543950335",
                        "0.0000000000000000000000000001",
                    ],
                );
                RuntimeValue::from_json_text(number).unwrap()
            }
            3 => RuntimeValue::String(text(tc)),
            4 => {
                let count = tc.draw(gs::integers::<usize>().max_value(2));
                RuntimeValue::Array(
                    (0..count)
                        .map(|_| value(tc, depth.saturating_sub(1)))
                        .collect(),
                )
            }
            _ => RuntimeValue::Object(object(tc, depth.saturating_sub(1))),
        }
    }

    fn text(tc: &TestCase) -> String {
        pick(
            tc,
            &[
                "",
                "a",
                "b",
                "1",
                "\u{e9}",
                "e\u{301}",
                "\u{1f600}",
                "\"\\\n",
                "\u{212b}",
                "\u{c5}",
            ],
        )
        .to_owned()
    }

    fn object(tc: &TestCase, depth: usize) -> JsonObject {
        let count = tc.draw(gs::integers::<usize>().max_value(2));
        (0..count).map(|_| (text(tc), value(tc, depth))).collect()
    }

    #[test]
    fn equal_inputs_are_exactly_the_inputs_with_equal_text() {
        assert_hegel(8192, |tc| {
            let left = object(&tc, 3);
            let right = if tc.draw(gs::booleans()) {
                object(&tc, 3)
            } else {
                left.clone()
            };
            let (a, b) = (exact_text(&left).unwrap(), exact_text(&right).unwrap());
            assert_eq!(left == right, a == b, "{a} {b}");
        });
    }

    #[test]
    fn equal_nested_inputs_repeat_until_the_nesting_limit() {
        let mut asked: ActionCallRecord = serde_json::from_value(json!({
            "actionId": "t.pay", "object": {"objectType": "t.P", "key": "p1"}, "input": {},
            "actor": "a", "turn": "t1", "transition": "pay", "from": "", "to": ""
        }))
        .unwrap();
        asked.attribution.effect_kind = Some("v2".to_owned());
        let trigger_type = asked.object.object_type.clone();
        norn_testkit::finite::check_property(1..=MAX_JSON_NESTING_DEPTH + 4, |levels| {
            let nested = |inner: RuntimeValue| {
                let value = (1..levels).fold(inner, |value, _| RuntimeValue::Array(vec![value]));
                JsonObject::from([("n".to_owned(), value)])
            };
            let input = nested(RuntimeValue::Null);
            assert!(levels >= MAX_JSON_NESTING_DEPTH - 1 || exact_text(&input).is_some());
            assert!(levels <= MAX_JSON_NESTING_DEPTH + 1 || exact_text(&input).is_none());
            if let Some(text) = exact_text(&input) {
                assert_eq!(exact_text(&nested(RuntimeValue::Null)), Some(text.clone()));
                assert_ne!(exact_text(&nested(RuntimeValue::Bool(true))), Some(text));
            }
            let mut record = asked.clone();
            record.input = input.clone();
            let state = FactState {
                version: FactVersion(1),
                values: Some(record.to_values()),
            };
            let expected = if exact_text(&input).is_some() {
                V2ReplayDecision::Replayed(record.clone())
            } else {
                V2ReplayDecision::ReplayMismatch
            };
            let named = Asked::Named {
                record: &record,
                delta: &ClaimDelta::default(),
                earlier: None,
            };
            let generated = Asked::Generated {
                action_id: &record.action_id,
                trigger_type: &trigger_type,
                fixed_trigger: None,
                actor: &record.actor,
                trace: None,
                input: &record.input,
            };
            assert_eq!(
                ActionCallRecord::from_values(&record.to_values()).as_ref(),
                Some(&record)
            );
            for form in [named, generated] {
                assert!(decide(&state, &form) == expected, "{levels}");
            }
        });
    }

    #[test]
    fn a_slot_without_a_readable_record_is_empty_only_before_its_first_use() {
        assert_hegel(256, |tc| {
            let version = tc.draw(gs::integers::<u64>().max_value(3));
            let values = tc.draw(gs::booleans()).then(|| object(&tc, 2));
            let unused = version == 0 && values.is_none();
            let host = Stub {
                v2: true,
                marked: "",
                recorded: Some(FactState {
                    version: FactVersion(version),
                    values,
                }),
            };
            attempt(|attempt| {
                let slot = CallSlot::of("t.pay", "turn");
                match slot.read(attempt, &host) {
                    Ok(_) => assert!(unused, "{version}"),
                    Err(stop) => {
                        assert!(!unused);
                        assert_eq!(stop, V2Stop::ReplayMismatch);
                    }
                }
            });
        });
    }

    #[test]
    fn a_repeat_reads_exactly_the_fields_its_form_names() {
        let digest = |fill: &str| format!("sha256:{}", fill.repeat(64));
        let trace = |id: &str, intent: &str, session: &str| json!({"traceId": id, "intentRef": intent, "sessionDigest": digest(session)});
        let kept: JsonObject = serde_json::from_value(json!({
            "actionId": "t.pay", "actionArtifactId": "t.pay.action", "actionVersion": "1.0.0",
            "effectKind": "v2", "ruleBinding": "bound", "object": {"objectType": "t.P", "key": "p1"},
            "input": {"n": 1}, "actor": "a", "turn": "t1", "transition": "pay", "from": "", "to": "",
            "trace": trace("one", "why", "0")
        }))
        .unwrap();
        let asked = ActionCallRecord::from_values(&kept).unwrap();
        let object = |ty: &str, key: &str| json!({"objectType": ty, "key": key});
        let pin = json!([{"entry": "limit", "objectType": "t.Limit", "key": "limit", "version": 1,
            "effectiveAt": "2026-01-01"}]);
        let principal = json!({"principal": "a", "policyVersion": "1",
            "subject": object("t.P", "p1"), "values": {"role": "clerk"}});
        let changes = [
            ("actionId", json!("t.other"), [false, false, false]),
            ("actionArtifactId", json!("t.other"), [true, true, true]),
            ("actionVersion", json!("2.0.0"), [true, true, true]),
            ("effectKind", json!("fire_transition"), [true, false, false]),
            ("ruleBinding", json!("other"), [false, true, true]),
            ("object", object("t.Q", "p1"), [false, false, false]),
            ("object", object("t.P", "p2"), [false, true, false]),
            ("input", json!({"n": 2}), [false, false, false]),
            ("effectiveInput", json!({"n": 2}), [true, true, true]),
            (
                "derivedValues",
                json!([{"field": "n", "value": 2}]),
                [true, true, true],
            ),
            (
                "preconditionOutcomes",
                json!([{"expression": "n", "satisfied": true}]),
                [true, true, true],
            ),
            ("parameterPins", pin, [true, true, true]),
            ("actor", json!("b"), [false, false, false]),
            ("turn", json!("t2"), [true, true, true]),
            ("transition", json!("other"), [true, true, true]),
            ("from", json!("other"), [true, true, true]),
            ("to", json!("other"), [true, true, true]),
            ("rowOperations", json!([{"n": 1}]), [true, true, true]),
            ("trace", trace("two", "why", "0"), [false, false, false]),
            ("trace", trace("one", "how", "0"), [false, false, false]),
            ("trace", trace("one", "why", "1"), [false, false, false]),
            ("trace", json!(null), [false, false, false]),
            ("principalInputs", principal, [true, true, true]),
            ("claimDeltaDigest", json!(digest("0")), [false, true, true]),
        ];
        let schema: serde_json::Value =
            serde_json::from_str(ActionCallRecord::schema_json()).unwrap();
        for field in schema["properties"].as_object().unwrap().keys() {
            assert!(changes.iter().any(|(name, ..)| name == field), "{field}");
        }
        let delta = ClaimDelta::default();
        let (trigger_type, trigger) = (ObjectTypeName("t.P".to_owned()), asked.object.clone());
        let generated = |fixed_trigger| Asked::Generated {
            action_id: &asked.action_id,
            trigger_type: &trigger_type,
            fixed_trigger,
            actor: &asked.actor,
            trace: asked.trace.as_ref(),
            input: &asked.input,
        };
        let forms = [
            Asked::Named {
                record: &asked,
                delta: &delta,
                earlier: None,
            },
            generated(None),
            generated(Some(&trigger)),
        ];
        norn_testkit::finite::check_property(changes, |(field, value, repeats)| {
            let mut values = kept.clone();
            values.insert(field.to_owned(), serde_json::from_value(value).unwrap());
            let changed = ActionCallRecord::from_values(&values).expect(field);
            assert_ne!(changed, asked, "{field}");
            let state = FactState {
                version: FactVersion(1),
                values: Some(values),
            };
            for (form, repeat) in forms.iter().zip(repeats) {
                let answer = if repeat {
                    V2ReplayDecision::Replayed(changed.clone())
                } else {
                    V2ReplayDecision::ReplayMismatch
                };
                assert!(decide(&state, form) == answer, "{field}");
            }
        });
    }
}
