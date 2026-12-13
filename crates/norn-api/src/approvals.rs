//! APPROVAL-1: a call of an approval-gated action parks as a decision.
//!
//! While an active `approval` definition gates an action, the shared action
//! dispatch prepares the call without committing it
//! ([`norn_kernel::prepare_action_intent`]). Only calls that reach commit park
//! as one `norn.decision@1` command. Approved calls execute under
//! the requester's own authority, pinned to the action digest
//! (APPROVAL-REVISION-1) and definitions version (APPROVAL-PIN-1), and recover
//! only on the requester's own retry (APPROVAL-RECOVERY-1).

mod parked;
pub(crate) use parked::{HeldCall, ParkedBinding, ParkedCall, StepAttempt};

use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http::StatusCode;
use norn_cell::MAIN_WORLD;
use norn_cell::decision_ledger::{ApprovalRefused, DecisionRow, Resolution};
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::RunStarter;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::cell_host::{CellCommit, CellHost, FactMutation, FactWrite};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, Command, CommandId, Effect, FactEvent, FactKey,
    FreshnessPolicy, Generation, IdempotencyKey, LogicalTime,
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::host::ActionCell;
use crate::refusal::Refusal;

/// The step id a parked call's decision carries.
pub const APPROVAL_STEP: &str = "approval";

/// The command id prefix of every parked call ([`command_id`]).
pub(crate) const COMMAND_PREFIX: &str = "norn.approval/";

/// The option that approves a parked call.
pub const APPROVE: &str = "approve";

/// The option that rejects a parked call.
pub const REJECT: &str = "reject";

/// Stable `approval.*` refusal codes.
pub mod approval_codes {
    /// A decider rejected this call.
    pub const REJECTED: &str = "approval.rejected";
    /// The decision this call waited on expired.
    pub const EXPIRED: &str = "approval.expired";
    /// APPROVAL-REVISION-1: the action changed after the call parked, so
    /// its approval does not cover it; call again to request a new one.
    pub const DEFINITION_CHANGED: &str = "approval.definition_changed";
    /// APPROVAL-RECOVERY-1: the flow step attempt this call was approved for
    /// no longer waits on it, so its approval never runs it.
    pub const ATTEMPT_ENDED: &str = "approval.attempt_ended";
}

/// The active approval gating one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Gate {
    pub(crate) definition: String,
    pub(crate) revision: u64,
    pub(crate) payload: Value,
}

/// The parked call a decision's `approval` member carries, as [`park`]
/// wrote it; `None` for anything else.
pub(crate) fn held_call(approval: &RuntimeValue) -> Option<HeldCall> {
    let text = |name: &str| {
        approval
            .get(name)
            .and_then(RuntimeValue::as_str)
            .map(str::to_owned)
    };
    let input = if let Some(exact) = approval.get("exactInput") {
        decode_exact(exact.as_str()?)?
    } else {
        let Some(RuntimeValue::Object(input)) = approval.get("input") else {
            return None;
        };
        input.clone()
    };
    Some(HeldCall {
        definition: text("definition")?,
        revision: norn_ir::runtime::decode(approval.get("revision")?).ok()?,
        call: ParkedCall {
            action: text("action")?,
            input,
            idempotency_key: text("idempotencyKey")?,
            requester: norn_ir::runtime::decode(approval.get("requester")?).ok()?,
            binding: ParkedBinding {
                action_digest: text("actionDigest").unwrap_or_default(),
                definitions_version: match approval.get("definitionsVersion") {
                    None => None,
                    Some(pin) => Some(norn_ir::runtime::decode(pin).ok()?),
                },
                intent_digest: text("intentDigest"),
            },
            attempt: match approval.get("attempt") {
                None => None,
                Some(attempt) => Some(StepAttempt::decode(attempt)?),
            },
            trace: match approval.get("trace") {
                None => None,
                Some(trace) => {
                    let decoded: norn_ir::TraceContext = norn_ir::runtime::decode(trace).ok()?;
                    decoded.validate().ok()?;
                    Some(decoded)
                }
            },
        },
    })
}

/// AUTH-INDEPENDENT-PERSON: the parked input as written. The outbox
/// keeps a command in Norn1 form, which normalizes text, so the exact spelling
/// the call's approval is granted for travels encoded beside it.
fn encode_exact(input: &RuntimeObject) -> Result<String, Refusal> {
    let exact = norn_ir::canonical::canonical_json_exact_of(input).map_err(Refusal::host)?;
    Ok(URL_SAFE_NO_PAD.encode(exact))
}

fn decode_exact(encoded: &str) -> Option<RuntimeObject> {
    let exact = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let RuntimeValue::Object(input) = RuntimeValue::from_json_text(exact).ok()? else {
        return None;
    };
    Some(input)
}

/// The decision a parked call waits on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingDecision {
    /// The decision id (`POST /v1/decisions/{id}:decide`).
    pub id: String,
    /// When it expires (logical milliseconds).
    pub expires_at_ms: u64,
}

/// `202`: the call waits for a person's approval; nothing was committed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingAction {
    /// Always `pending`.
    pub outcome: String,
    /// The decision it waits on.
    pub decision: PendingDecision,
}

/// What the gate holds a call to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Held {
    /// It waits on this decision; nothing was committed.
    Pending(PendingAction),
    /// A decider approved exactly this call: it commits now.
    Approved,
}

/// The active approval gating `action_id`, if one does.
///
/// # Errors
/// A host failure.
pub(crate) fn gate<E: SqlEngine>(
    cell: &ActionCell<E>,
    action_id: &str,
) -> Result<Option<Gate>, Refusal> {
    let reader = cell.owner().read();
    for definition in crate::approval_definitions::active_approvals_in(&reader)? {
        let payload: Value = serde_json::from_str(&definition.payload).map_err(Refusal::host)?;
        if payload.get("action").and_then(Value::as_str) == Some(action_id) {
            return Ok(Some(Gate {
                definition: definition.id,
                revision: definition.revision,
                payload,
            }));
        }
    }
    Ok(None)
}

/// The decision request a parked call carries (`norn.decision@1` input).
fn request(gate: &Gate) -> Value {
    let action = gate.payload.get("action").cloned().unwrap_or(Value::Null);
    let mut request = serde_json::json!({
        "question": gate.payload.get("question").cloned().unwrap_or(Value::Null),
        "risk": gate.payload.get("risk").cloned().unwrap_or_else(|| Value::String("medium".into())),
        "options": [
            { "id": APPROVE, "label": "Approve", "scope": "This call", "effect": { "action": action } },
            { "id": REJECT, "label": "Reject", "scope": "This call",
              "effect": { "binding": gate.definition } }
        ],
        "decider": gate.payload.get("decider").cloned().unwrap_or(Value::Null),
    });
    if let (Some(object), Some(expires)) =
        (request.as_object_mut(), gate.payload.get("expiresInMs"))
    {
        object.insert("expiresInMs".to_owned(), expires.clone());
    }
    request
}

/// The command id of a parked call: one per action, its effective
/// definition's digest, the gate revision holding it, input, idempotency
/// key, requester and definitions pin, so the same call parks once, and an
/// approval approves exactly the call it was asked about under the action
/// it was asked about (APPROVAL-REVISION-1).
///
/// APPROVAL-PIN-1: a pinned call's id also hashes its pin, under its own
/// domain tag, so the requester's retry under another catalog (unpinned, or
/// pinned to another version) is another call that parks for a fresh
/// decision, never the earlier approval.
fn command_id(gate: &Gate, parked_call: &ParkedCall) -> Result<String, Refusal> {
    call_command_id(
        gate,
        &CallParts {
            action: &parked_call.action,
            action_digest: &parked_call.binding.action_digest,
            idempotency_key: &parked_call.idempotency_key,
            requester: &parked_call.requester.subject,
            input: &parked_call.input,
            definitions_version: parked_call.binding.definitions_version,
            trace: parked_call.trace.as_ref(),
        },
    )
}

/// What identifies a parked call besides its gate ([`command_id`]).
pub(crate) struct CallParts<'a> {
    pub(crate) action: &'a str,
    pub(crate) action_digest: &'a str,
    pub(crate) idempotency_key: &'a str,
    pub(crate) requester: &'a str,
    pub(crate) input: &'a RuntimeObject,
    pub(crate) definitions_version: Option<u64>,
    pub(crate) trace: Option<&'a norn_ir::TraceContext>,
}

/// [`command_id`] from the call's parts: what an approval replay compares.
pub(crate) fn call_command_id(gate: &Gate, parts: &CallParts<'_>) -> Result<String, Refusal> {
    let call = (
        parts.action,
        parts.action_digest,
        &gate.definition,
        gate.revision,
        parts.idempotency_key,
        parts.requester,
        parts.input,
    );
    let digest = match (parts.definitions_version, parts.trace) {
        (None, None) => norn_ir::canonical::domain_hash_hex(b"norn.approval.call/2\0", &call),
        (Some(pin), None) => {
            norn_ir::canonical::domain_hash_hex(b"norn.approval.pinned-call/2\0", &(call, pin))
        }
        (None, Some(trace)) => {
            norn_ir::canonical::domain_hash_hex(b"norn.approval.traced-call/1\0", &(call, trace))
        }
        (Some(pin), Some(trace)) => norn_ir::canonical::domain_hash_hex(
            b"norn.approval.pinned-traced-call/1\0",
            &(call, pin, trace),
        ),
    }
    .map_err(Refusal::host)?;
    Ok(format!(
        "{COMMAND_PREFIX}{}",
        digest.get(..32).unwrap_or(&digest)
    ))
}

fn runtime(value: &Value) -> Result<RuntimeValue, Refusal> {
    RuntimeValue::from_json(value.clone()).map_err(Refusal::host)
}

/// APPROVAL-REVISION-1: the action or its gate changed after the call
/// parked; its approval does not cover the call as it would run now.
pub(crate) fn definition_changed() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        approval_codes::DEFINITION_CHANGED,
        "the action changed since this call was approved",
        "the approval covers the action and gate as they were when the call parked; call again to request a new approval",
    )
}

/// `approval.attempt_ended`: the step attempt the approved call was for no
/// longer waits on it.
pub(crate) fn attempt_ended() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        approval_codes::ATTEMPT_ENDED,
        "the run step this call was approved for no longer waits on it",
        "an approval runs a step's call only while that exact step attempt is pending",
    )
}

/// S6b: the invocation an approved call is bound to, read under the
/// caller's cell hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Binding {
    /// A direct call: only a direct call runs it.
    Direct,
    /// A flow step attempt's call: only that attempt's own dispatch runs it.
    Step(StepAttempt),
    /// A step's call parked before attempts were recorded, whose run no
    /// longer waits on it: nothing runs it.
    Ended,
}

/// S6b: what `row`'s approved call `held` is bound to. A call parked with
/// its step attempt is bound to that attempt. A call parked before attempts
/// were recorded is bound by its approval's recorded run: a direct call when
/// that is no flow run (a direct call's approval records its own parked
/// command), else that run's pending step attempt that makes exactly this
/// call now, if one does.
///
/// # Errors
/// A host failure.
pub(crate) fn binding<E: SqlEngine>(
    cell: &ActionCell<E>,
    row: &norn_cell::decision_ledger::ApprovedCall,
    held: &HeldCall,
) -> Result<Binding, Refusal> {
    if let Some(attempt) = &held.call.attempt {
        return Ok(Binding::Step(attempt.clone()));
    }
    if cell
        .owner()
        .read()
        .flow_run(MAIN_WORLD, &row.run_id)
        .map_err(Refusal::host)?
        .is_none()
    {
        return Ok(Binding::Direct);
    }
    Ok(
        crate::flow_driver::attempt_of_run(cell.owner(), &row.run_id, &held.call.idempotency_key)?
            .map_or(Binding::Ended, Binding::Step),
    )
}

/// S6b: whether the approved call of `decision_id` may still run: a direct
/// call always may; a flow step's call only while the exact step attempt it
/// is bound to ([`binding`]) waits on it, or once it committed (its
/// replay).
///
/// # Errors
/// A host failure.
pub(crate) fn attempt_live<E: SqlEngine>(
    cell: &ActionCell<E>,
    decision_id: &str,
) -> Result<bool, Refusal> {
    let Some(row) = cell
        .owner()
        .read()
        .approved_call(MAIN_WORLD, decision_id)
        .map_err(Refusal::host)?
    else {
        return Ok(true);
    };
    let (held, state) = approved_state(cell, &row)?;
    if matches!(state, CallState::Committed(_)) {
        return Ok(true);
    }
    match binding(cell, &row, &held)? {
        Binding::Direct => Ok(true),
        Binding::Step(attempt) => attempt.waiting(cell.owner()),
        Binding::Ended => Ok(false),
    }
}

/// S2: whether `principal`, the authenticated principal of the request
/// running a call, is the parked call's requester: the same subject, actor
/// kind and role table, and never another accountable person than the one
/// recorded. Its roles are the ones verified now.
pub(crate) fn is_requester(principal: Option<&RunStarter>, requester: &RunStarter) -> bool {
    principal.is_some_and(|principal| {
        principal.subject == requester.subject
            && principal.actor_kind == requester.actor_kind
            && principal.role_table == requester.role_table
            && norn_kernel::retained_person_matches(
                requester.accountable_person.as_deref(),
                principal.accountable_person.as_deref(),
            )
    })
}

/// AUTH-INDEPENDENT-PERSON: the prepared-intent digest the approval
/// `decision_id` was granted for, which the call's commit must match. A call
/// parked before intents were bound names none: its approval covers no
/// commit, and that is recorded as final (call again for a fresh approval).
///
/// # Errors
/// `approval.definition_changed`; a host failure.
pub(crate) fn approved_intent<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    decision_id: &str,
) -> Result<String, Refusal> {
    let digest =
        approved_call(cell, decision_id)?.and_then(|(held, _)| held.call.binding.intent_digest);
    match digest {
        Some(digest) => Ok(digest),
        None => Err(refuse(cell, decision_id, definition_changed())?),
    }
}

/// S2: the approval `decision_id` is consumed only by its parked
/// requester's own authenticated request; any other principal is denied,
/// and nothing is recorded. S5a: and only by the invocation it is bound to
/// ([`binding`], S6b): a flow step's call by the flow's own dispatch of that
/// exact step attempt (`attempt`, carried by the trusted invocation, never
/// derived from the idempotency key), a direct call by a direct call. Any
/// other invocation is denied the same way.
///
/// # Errors
/// The opaque action denial; a host failure.
pub(crate) fn require_requester<E: SqlEngine>(
    cell: &ActionCell<E>,
    decision_id: &str,
    principal: Option<&RunStarter>,
    attempt: Option<&StepAttempt>,
) -> Result<(), Refusal> {
    let row = cell
        .owner()
        .read()
        .approved_call(MAIN_WORLD, decision_id)
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("an approved call lost its record"))?;
    let (held, _state) = approved_state(cell, &row)?;
    let bound = match (binding(cell, &row, &held)?, attempt) {
        (Binding::Direct, None) => true,
        (Binding::Step(bound), Some(attempt)) => bound == *attempt,
        _other => false,
    };
    if bound && is_requester(principal, &held.call.requester) {
        Ok(())
    } else {
        Err(crate::actions::action_denied())
    }
}

fn rejected() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        approval_codes::REJECTED,
        "a decider rejected this call",
        "the approval this call waited on was rejected; nothing was committed",
    )
}

fn expired() -> Refusal {
    Refusal::new(
        StatusCode::GONE,
        approval_codes::EXPIRED,
        "the approval this call waited on expired",
        "no one decided before its deadline; nothing was committed",
    )
}

/// What a resolved approval holds its call to.
fn resolved(row: &DecisionRow) -> Result<Held, Refusal> {
    match row.resolved.resolution {
        Resolution::Decided if row.resolved.choice.as_deref() == Some(APPROVE) => {
            Ok(Held::Approved)
        }
        Resolution::Expired => Err(expired()),
        Resolution::Decided | Resolution::Withdrawn => Err(rejected()),
    }
}

/// Hold `parked_call` behind `gate`: an approved call commits; a rejected or
/// expired one is refused; otherwise it parks as one `norn.decision@1`
/// command carrying the call, and answers the decision it waits on. The same
/// call parked again answers the same decision.
///
/// # Errors
/// `approval.rejected`, `approval.expired`; a host failure.
pub(crate) fn hold<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    gate: &Gate,
    parked_call: &ParkedCall,
    (now, settle): (LogicalTime, bool),
) -> Result<Held, Refusal> {
    let id = command_id(gate, parked_call)?;
    let decision_id = crate::decisions::decision_id(&id, 1)?;
    if let Some(row) = cell
        .owner()
        .read()
        .decision_resolution(MAIN_WORLD, &decision_id)
        .map_err(Refusal::host)?
    {
        return resolved(&row);
    }
    let unparked = cell
        .owner()
        .read()
        .pending_command(&id)
        .map_err(Refusal::host)?
        .is_none();
    if unparked {
        park(cell, gate, parked_call, &id)?;
    }
    let parked = cell
        .owner()
        .read()
        .pending_command(&id)
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("a parked call is missing"))?;
    let Some(decision) = crate::decisions::open_decision(cell.owner(), &parked)? else {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            crate::decisions::decision_codes::RESOLVED,
            "the approval is being resolved",
            "call again with the same idempotency key",
        ));
    };
    if now.as_millis() >= decision.expires_at_ms {
        if settle {
            crate::decisions::expire(cell, &decision, now)?;
        }
        return Err(expired());
    }
    Ok(Held::Pending(PendingAction {
        outcome: "pending".to_owned(),
        decision: PendingDecision {
            id: decision.id,
            expires_at_ms: decision.expires_at_ms,
        },
    }))
}

/// Commit the parked command for `parked_call`, alone.
fn park<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    gate: &Gate,
    parked_call: &ParkedCall,
    id: &str,
) -> Result<(), Refusal> {
    let starter = norn_ir::runtime::encode(&parked_call.requester).map_err(Refusal::host)?;
    let text = |value: &str| RuntimeValue::String(value.to_owned());
    let mut approval: RuntimeObject = BTreeMap::from([
        ("definition".to_owned(), text(&gate.definition)),
        (
            "revision".to_owned(),
            norn_ir::runtime::encode(&gate.revision).map_err(Refusal::host)?,
        ),
        ("action".to_owned(), text(&parked_call.action)),
        (
            "actionDigest".to_owned(),
            text(&parked_call.binding.action_digest),
        ),
        (
            "input".to_owned(),
            RuntimeValue::Object(parked_call.input.clone()),
        ),
        (
            "exactInput".to_owned(),
            text(&encode_exact(&parked_call.input)?),
        ),
        (
            "idempotencyKey".to_owned(),
            text(&parked_call.idempotency_key),
        ),
        ("requester".to_owned(), starter),
    ]);
    if let Some(pin) = parked_call.binding.definitions_version {
        approval.insert(
            "definitionsVersion".to_owned(),
            norn_ir::runtime::encode(&pin).map_err(Refusal::host)?,
        );
    }
    if let Some(attempt) = &parked_call.attempt {
        approval.insert("attempt".to_owned(), attempt.encode()?);
    }
    if let Some(trace) = &parked_call.trace {
        approval.insert("trace".to_owned(), trace.to_runtime_value());
    }
    if let Some(digest) = &parked_call.binding.intent_digest {
        approval.insert("intentDigest".to_owned(), text(digest));
    }
    let payload: RuntimeObject = BTreeMap::from([
        ("kind".to_owned(), text("perform")),
        (
            "function".to_owned(),
            text(crate::flow_definitions::DECISION_FUNCTION),
        ),
        ("functionVersion".to_owned(), text("1")),
        ("runId".to_owned(), text(id)),
        ("step".to_owned(), text(APPROVAL_STEP)),
        ("attempt".to_owned(), runtime(&Value::from(1))?),
        ("idempotencyKey".to_owned(), text(id)),
        (
            "input".to_owned(),
            RuntimeValue::Object(BTreeMap::from([(
                APPROVAL_STEP.to_owned(),
                runtime(&request(gate))?,
            )])),
        ),
        ("approval".to_owned(), RuntimeValue::Object(approval)),
    ]);
    let commit = CellCommit {
        effects: vec![Effect::Perform(Command {
            id: CommandId(id.to_owned()),
            generation: Generation(1),
            idempotency_key: IdempotencyKey(id.to_owned()),
            freshness: FreshnessPolicy::AppendOnly,
            deadline: None,
            payload,
        })],
        ..CellCommit::<FactEvent, RuntimeObject, RuntimeObject>::empty()
    };
    CellHost::commit(cell, commit).map_err(|error| Refusal::from_commit_host_error(&error))?;
    Ok(())
}

/// APPROVAL-RECOVERY-1: where an approved call stands.
#[derive(Debug, Clone)]
pub(crate) enum CallState {
    /// Approved, not yet executed: the requester's retry or the approver's
    /// replay runs it.
    NotExecuted,
    /// Exactly this call committed; its idempotency record.
    Committed(Box<ActionCallRecord>),
    /// It was refused while it ran, for good: the refusal's code.
    Refused(String),
}

/// The approved call of `decision_id` and where it stands; `None` when the
/// decision approved no call.
///
/// # Errors
/// A host failure.
pub(crate) fn approved_call<E: SqlEngine>(
    cell: &ActionCell<E>,
    decision_id: &str,
) -> Result<Option<(HeldCall, CallState)>, Refusal> {
    let Some(row) = cell
        .owner()
        .read()
        .approved_call(MAIN_WORLD, decision_id)
        .map_err(Refusal::host)?
    else {
        return Ok(None);
    };
    approved_state(cell, &row).map(Some)
}

/// The parked call `row` approved and where it stands.
///
/// # Errors
/// A host failure: the parked command is gone or unreadable.
pub(crate) fn approved_state<E: SqlEngine>(
    cell: &ActionCell<E>,
    row: &norn_cell::decision_ledger::ApprovedCall,
) -> Result<(HeldCall, CallState), Refusal> {
    let held = cell
        .owner()
        .read()
        .outbox_command(&row.command_id)
        .map_err(Refusal::host)?
        .and_then(|command| {
            command
                .command
                .get("payload")
                .and_then(|payload| payload.get("approval"))
                .and_then(held_call)
        })
        .ok_or_else(|| Refusal::host("an approved call's parked command is missing"))?;
    if let Some(refused) = &row.refused {
        return Ok((held, CallState::Refused(refused.code.clone())));
    }
    let key = FactKey::new(
        ACTION_CALL_TYPE,
        format!("{}/{}", held.call.action, held.call.idempotency_key),
    );
    let recorded = CellHost::load(cell, &key).map_err(Refusal::host)?;
    let exact = recorded.values.as_ref().map(|values| {
        ActionCallRecord::from_values(values).filter(|record| {
            record.action_id == held.call.action
                && record.actor == held.call.requester.subject
                && same_input(&record.input, &held.call.input)
                && record.trace == held.call.trace
        })
    });
    let conflict = || CallState::Refused("action.idempotency_conflict".to_owned());
    let state = match (row.consumed_seq, exact) {
        (Some(_seq), Some(Some(record))) => CallState::Committed(Box::new(record)),
        (Some(_seq), _missing) => {
            return Err(Refusal::host(
                "an approved call's consuming commit lost its record",
            ));
        }
        (None, None) => match &held.call.attempt {
            Some(attempt) if !attempt.waiting(cell.owner())? => {
                CallState::Refused(approval_codes::ATTEMPT_ENDED.to_owned())
            }
            _waiting_or_direct => CallState::NotExecuted,
        },
        (None, Some(Some(record))) => {
            let seq = crate::actions::record_commit_seq(
                cell.owner(),
                &held.call.action,
                &held.call.idempotency_key,
            )?;
            let consumed = cell
                .owner()
                .read()
                .approval_consumed_at(MAIN_WORLD, seq)
                .map_err(Refusal::host)?;
            match consumed {
                None => CallState::Committed(Box::new(record)),
                Some(_other) => conflict(),
            }
        }
        (None, Some(None)) => conflict(),
    };
    Ok((held, state))
}

/// Whether two call inputs are one input under Norn1 equality, the rule the
/// parked command stores and identifies its call by.
fn same_input(recorded: &RuntimeObject, parked: &RuntimeObject) -> bool {
    let norn1 = norn_ir::canonical::canonical_json_of::<RuntimeObject>;
    matches!((norn1(recorded), norn1(parked)), (Ok(left), Ok(right)) if left == right)
}

/// The decision that approved the parked call `command`, if one did.
///
/// # Errors
/// A host failure.
pub(crate) fn approving_decision<E: SqlEngine>(
    cell: &ActionCell<E>,
    command: &str,
) -> Result<Option<String>, Refusal> {
    let decision_id = crate::decisions::decision_id(command, 1)?;
    let row = cell
        .owner()
        .read()
        .decision_resolution(MAIN_WORLD, &decision_id)
        .map_err(Refusal::host)?;
    Ok(row
        .filter(|row| {
            row.resolved.resolution == Resolution::Decided
                && row.resolved.choice.as_deref() == Some(APPROVE)
        })
        .map(|_| decision_id))
}

/// The refusal recorded for the approved call of `decision_id`, as its
/// callers get it, if one is recorded.
///
/// # Errors
/// A host failure.
pub(crate) fn recorded_refusal<E: SqlEngine>(
    cell: &ActionCell<E>,
    decision_id: &str,
) -> Result<Option<Refusal>, Refusal> {
    Ok(cell
        .owner()
        .read()
        .approved_call(MAIN_WORLD, decision_id)
        .map_err(Refusal::host)?
        .and_then(|row| row.refused)
        .map(|refused| {
            let status = StatusCode::from_u16(refused.status).unwrap_or(StatusCode::CONFLICT);
            Refusal::new(
                status,
                &refused.code,
                "this approved call was refused when it ran",
                "its approval never runs it again; call with a new idempotency key to ask for a new approval",
            )
            .with_category(
                crate::refusal::RefusalCategory::from_wire_name(&refused.category)
                    .unwrap_or_else(|| crate::refusal::RefusalCategory::of_status(status)),
            )
        }))
}

/// [`refuse`] under the approving decision `approval`, when the refused try
/// ran under one: the refusal the caller gets (a host failure recording it
/// in its place).
pub(crate) fn refused_under<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    approval: Option<&str>,
    refusal: Refusal,
) -> Refusal {
    match approval {
        Some(decision_id) => refuse(cell, decision_id, refusal).unwrap_or_else(|host| host),
        None => refusal,
    }
}

/// Record `refusal` as final for the approved call of `decision_id` when it
/// decides the call (anything but a host failure or a denial of authority,
/// which is decided anew on every try), in its own commit under the cell
/// the refused try holds; `refusal` back, or the refusal recorded first.
///
/// # Errors
/// A host failure recording it; nothing is recorded and the call stays
/// approved and not executed.
pub(crate) fn refuse<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    decision_id: &str,
    refusal: Refusal,
) -> Result<Refusal, Refusal> {
    if refusal.is_unrecorded_approval_refusal() {
        return Ok(refusal);
    }
    if let Some(recorded) = recorded_refusal(cell, decision_id)? {
        return Ok(recorded);
    }
    if let Some((_held, CallState::Committed(_))) = approved_call(cell, decision_id)? {
        return Ok(refusal);
    }
    let refused = ApprovalRefused {
        decision_id: decision_id.to_owned(),
        status: refusal.status,
        code: refusal.code.clone(),
        category: refusal.category.wire_name().to_owned(),
    };
    match cell.commit_approval_refusal(&refused) {
        Ok(_receipt) => Ok(refusal),
        Err(error) => Err(Refusal::from_commit_host_error(&error)),
    }
}

/// APPROVAL-WHEN-1: whether `gate` holds a call whose commit carries
/// `writes`. Without `when`, every call. Otherwise the call's target record
/// (the object the kernel's `norn.ActionCall` record names) is compared; a
/// target with no proposed values or without the property, or values the
/// comparison cannot order, hold the call (fail closed).
///
/// how values compare comes from the target property's declared
/// type (`semantics` of the target's object type and the property): a
/// number compares as an exact decimal, text and other literals compare as
/// written (`"1"` and `"1.0"` differ), and a type with no comparison holds
/// the call.
pub(crate) fn applies(
    gate: &Gate,
    writes: &[FactWrite],
    semantics: impl Fn(&str, &str) -> Option<Compared>,
) -> bool {
    let Some(when) = gate.payload.get("when") else {
        return true;
    };
    let (Some(property), Some(op), Some(expected)) = (
        when.get("property").and_then(Value::as_str),
        when.get("op").and_then(Value::as_str),
        when.get("value"),
    ) else {
        return true;
    };
    let values_of = |key: &FactKey| {
        writes
            .iter()
            .filter(|write| write.key == *key)
            .find_map(|write| match &write.mutation {
                FactMutation::Put { values } => Some(values),
                FactMutation::Delete => None,
            })
    };
    let target = writes
        .iter()
        .filter(|write| write.key.object_type.as_str() == norn_kernel::ACTION_CALL_TYPE)
        .find_map(|write| match &write.mutation {
            FactMutation::Put { values } => match values.get("object") {
                Some(RuntimeValue::Object(object)) => match (
                    object.get("objectType").and_then(RuntimeValue::as_str),
                    object.get("key").and_then(RuntimeValue::as_str),
                ) {
                    (Some(object_type), Some(key)) => Some(FactKey::new(object_type, key)),
                    _ => None,
                },
                _ => None,
            },
            FactMutation::Delete => None,
        });
    let Some(target) = target else {
        return true;
    };
    let Some(actual) = values_of(&target).and_then(|values| values.get(property)) else {
        return true;
    };
    match semantics(target.object_type.as_str(), property) {
        Some(Compared::Decimal) => compare(actual, op, expected).unwrap_or(true),
        Some(Compared::Literal) => literal(actual, op, expected).unwrap_or(true),
        None => true,
    }
}

/// How a `when` condition compares a property, from its declared type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compared {
    /// An integer or decimal: ordered, as exact decimals.
    Decimal,
    /// Text, an enum, a boolean, a date or a reference: equal as written.
    Literal,
}

/// The comparison `object_type.property` takes in `model`; `None` when its
/// type has none (or is unknown), which holds the call.
pub(crate) fn semantics_in(
    model: &norn_cell::Model,
    object_type: &str,
    property: &str,
) -> Option<Compared> {
    use norn_ir::PropertyType;
    let types = model.effective_property_types(object_type).ok()?;
    let (_, kind) = types.into_iter().find(|(id, _)| id == property)?;
    match kind? {
        PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. } => Some(Compared::Decimal),
        PropertyType::Text { .. }
        | PropertyType::Enum { .. }
        | PropertyType::Boolean {}
        | PropertyType::Date {}
        | PropertyType::Ref { .. } => Some(Compared::Literal),
        PropertyType::Timestamp { .. }
        | PropertyType::Duration { .. }
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. } => None,
    }
}

/// `actual op expected` for a literal: only `eq` and `ne`, of the same JSON
/// shape, compared as written; `None` otherwise.
fn literal(actual: &RuntimeValue, op: &str, expected: &Value) -> Option<bool> {
    let equal = match (actual, expected) {
        (RuntimeValue::String(left), Value::String(right)) => left == right,
        (RuntimeValue::Bool(left), Value::Bool(right)) => left == right,
        _ => return None,
    };
    match op {
        "eq" => Some(equal),
        "ne" => Some(!equal),
        _ => None,
    }
}

/// `actual op expected` as exact decimals, or `None` when either is not one
/// or `op` is not a comparison.
fn compare(actual: &RuntimeValue, op: &str, expected: &Value) -> Option<bool> {
    use std::cmp::Ordering;
    let decimal = |value: &RuntimeValue| match value {
        RuntimeValue::Number(number) => Some(*number),
        RuntimeValue::String(text) => norn_ir::Decimal::parse(text).ok(),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    };
    let expected_decimal = match expected {
        Value::Number(number) if number.is_i64() || number.is_u64() => {
            norn_ir::Decimal::parse(&number.to_string()).ok()
        }
        Value::Number(_) => return None,
        Value::String(text) => norn_ir::Decimal::parse(text).ok(),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    };
    let ordering: Option<Ordering> = match (decimal(actual), expected_decimal) {
        (Some(left), Some(right)) => left.partial_cmp(&right),
        _ => None,
    };
    Some(match (op, ordering?) {
        ("eq", ordering) => ordering == Ordering::Equal,
        ("ne", ordering) => ordering != Ordering::Equal,
        ("lt", ordering) => ordering == Ordering::Less,
        ("le", ordering) => ordering != Ordering::Greater,
        ("gt", ordering) => ordering == Ordering::Greater,
        ("ge", ordering) => ordering != Ordering::Less,
        _ => return None,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "fixture values")]
mod tests {
    //! APPROVAL-WHEN-1: which calls a narrowed approval holds.
    use super::*;
    use hegel::generators as gs;
    use norn_kernel::cell_host::FactVersion;
    use serde_json::json;

    fn gate(when: &Value) -> Gate {
        Gate {
            definition: "purchasing.large_requests".to_owned(),
            revision: 1,
            payload: json!({"action":"purchasing.request.submit","when":when}),
        }
    }

    /// The purchase request's declared types: `amount` a decimal, `status`
    /// and `code` text.
    fn typed(object_type: &str, property: &str) -> Option<Compared> {
        match (object_type, property) {
            ("purchasing.PurchaseRequest", "amount") => Some(Compared::Decimal),
            ("purchasing.PurchaseRequest", "status" | "code") => Some(Compared::Literal),
            _ => None,
        }
    }

    fn put_at(object_type: &str, key: &str, values: Value) -> FactWrite {
        let object = RuntimeValue::from_json(values).unwrap();
        let values = object.as_object().unwrap().clone();
        FactWrite {
            key: FactKey::new(object_type, key),
            expected: FactVersion(1),
            mutation: FactMutation::Put { values },
        }
    }

    #[hegel::test(crate::hegel_cases(64))]
    fn a_parked_call_reads_back_its_exact_input_or_none(tc: hegel::TestCase) {
        let source = include_str!("../tests/fixtures/parked-approval.json");
        let parked = |exact: Value| {
            let mut value: Value = serde_json::from_str(source).unwrap();
            *value.get_mut("exactInput").unwrap() = exact;
            RuntimeValue::from_json(value).unwrap()
        };
        let title = tc.draw(gs::from_regex("[a-zA-Z\u{e9}\u{301}\u{202e} ]{0,12}"));
        let encoded = URL_SAFE_NO_PAD.encode(json!({ "title": title }).to_string());
        let call = held_call(&parked(json!(encoded))).unwrap().call;
        let read = call.input.get("title");
        assert_eq!(read, Some(&RuntimeValue::String(title.clone())));
        assert_eq!(held_call(&parked(Value::Null)), None);
        let number = tc.draw(gs::integers::<i64>());
        assert_eq!(held_call(&parked(json!(number))), None);
        let parts = || {
            hegel::tuples!(
                crate::ints::<u8>(0, 127),
                crate::ints::<u8>(0, 2),
                crate::ints::<u8>(0, 2)
            )
        };
        let (first, second) = (tc.draw(parts()), tc.draw(parts()));
        let id = |(bits, pin, trace): (u8, u8, u8)| {
            let part = |mask: u8| if bits & mask == 0 { "a" } else { "b" };
            let mut active = gate(&Value::Null);
            active.definition = part(1).into();
            active.revision = if bits & 2 == 0 { 1 } else { 2 };
            let mut call = call.clone();
            call.action = part(4).into();
            call.binding.action_digest = part(8).into();
            call.idempotency_key = part(16).into();
            call.requester.subject = part(32).into();
            call.input =
                RuntimeObject::from([("title".into(), RuntimeValue::String(part(64).into()))]);
            call.binding.definitions_version = [None, Some(1), Some(2)][usize::from(pin)];
            let traced = [None, Some("x"), Some("y")][usize::from(trace)];
            call.trace = traced.map(|id| serde_json::from_value(json!({ "traceId": id })).unwrap());
            command_id(&active, &call).unwrap()
        };
        assert_eq!(id(first), id(first));
        assert_eq!(
            id(first) == id(second),
            first == second,
            "{first:?} {second:?}"
        );
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn when_reads_the_target_record_by_its_exact_key(tc: hegel::TestCase) {
        let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
        let large = gate(&json!({"property":"amount","op":"gt","value":"1000"}));
        let pr = |key, amount| put_at("purchasing.PurchaseRequest", key, json!({"amount": amount}));
        let line = || put_at("purchasing.Line", "A-1", json!({ "amount": "5" }));
        let object = json!({"objectType":"purchasing.PurchaseRequest","key":generated.as_str()});
        let record = json!({"amount":"1","object":object});
        let call = || {
            put_at(
                "norn.ActionCall",
                "purchasing.request.submit/k1",
                record.clone(),
            )
        };
        let target = vec![
            call(),
            line(),
            pr("PR-1", "3"),
            pr(generated.as_str(), "2500.00"),
        ];
        for (writes, why) in [
            (target, "the target's 2500 waits"),
            (vec![call(), line()], "no target values: held"),
            (vec![pr(generated.as_str(), "5")], "no call record: held"),
        ] {
            assert!(applies(&large, &writes, typed), "{why}");
        }
    }
}
