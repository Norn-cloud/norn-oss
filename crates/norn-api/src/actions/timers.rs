//! V2 action timer delivery (`norn.action.timer/v1`).
//!
//! An action timer runs as a dedicated service subject under the active
//! definitions and ordinary action, row and marking policies. Its successful
//! action commit consumes precisely the scheduling incarnation. A declared
//! precondition/conflict refusal, a terminal stale-instance refusal (already
//! consumed/missing claim, incompatible lifecycle transition, or superseded
//! pinned deadline) consumes it with an audit event, fenced at the head the
//! decision read. All other failures (including policy denials, IFC denials,
//! CAS conflicts, and host errors) leave it pending for due-work backoff.

use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::due_retry;
use norn_cell::engine::SqlEngine;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::timer::{
    ACTION_TIMER_PAYLOAD_TYPE, ActionTimerDeadline, ActionTimerSchedule, ActionTimerSpec,
};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactKind, RuntimeObject, RuntimeValue, SliceReadPolicy,
};
use norn_kernel::action_commit::v2_exec::{V2_EXTENSION, V2Policy};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionReadAuthzRequest, ActionRefusal, CellHost, DecisionTurn,
    DueTimer, FactKey, LedgerSeq, LogicalTime, RefusalCategory, Timer, World, commit_action,
    resolve_next_local_day_start_millis,
};
use serde::Deserialize;

use crate::authz::{AccessRequest, KernelAuthorizer, Operation};
use crate::host::{ActionCell, DevHost};
use crate::principal::TIMER_KEY_PREFIX;
use crate::refusal::Refusal;

/// Internal service subject bound while dispatching validated action timers.
pub const TIMER_PRINCIPAL: &str = "service:norn.timer";
/// Initial backoff (in milliseconds) after a retryable timer delivery failure.
pub const STUCK_RETRY_MS: u64 = 5_000;
/// Maximum backoff (in milliseconds) for repeated retryable timer failures.
pub const MAX_STUCK_RETRY_MS: u64 = 60_000;
const MAX_DUE_PER_TURN: usize = 64;

/// Summary of one bounded [`run_due`] sweep over eligible action timers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueWork {
    /// Number of due action timers resolved (committed or terminally refused).
    pub timers: usize,
    /// Retryable failures recorded for backoff, paired with their timer id.
    pub failed: Vec<(String, Refusal)>,
    /// Earliest next eligible timer timestamp (in epoch ms), if any remain.
    pub next: Option<u64>,
}

#[derive(Deserialize)]
struct V2ActionExt {
    action: V2ActionDecl,
}

#[derive(Deserialize)]
struct V2ActionDecl {
    contract: ActionContractV2,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    timers: Vec<ActionTimerSpec>,
}

struct RetainedActions {
    version: u64,
    receipt_sha256: String,
    actions: Vec<(ArtifactEnvelope, ActionRoot)>,
    policy: V2Policy,
}

struct InstancePin<'a> {
    binding: &'a str,
    object_type: &'a str,
    object_id: &'a str,
    property: &'a str,
    date: &'a str,
    timezone: &'a str,
}

struct Delivery<'a> {
    source: &'a str,
    timer: &'a str,
    action: &'a str,
    ids: &'a RuntimeObject,
    instance_pin: Option<InstancePin<'a>>,
}

/// The declared v2 `action.timers` entry `(timer_id, target)` and the source
/// action's optional IANA timezone, if present.
#[must_use]
pub fn v2_timer_spec(
    action: &ActionRoot,
    timer_id: &str,
    target: &str,
) -> Option<(ActionTimerSpec, Option<String>)> {
    let decl = v2_declaration(action)?;
    let timezone = decl.timezone;
    let spec = decl
        .timers
        .into_iter()
        .find(|entry| entry.id == timer_id && entry.action == target)?;
    Some((spec, timezone))
}

fn v2_contract(action: &ActionRoot) -> Option<ActionContractV2> {
    v2_declaration(action).map(|decl| decl.contract)
}

fn v2_declaration(action: &ActionRoot) -> Option<V2ActionDecl> {
    let raw = action.extensions.as_ref()?.get(V2_EXTENSION)?;
    let value = serde_json::to_value(raw).ok()?;
    serde_json::from_value::<V2ActionExt>(value)
        .ok()
        .map(|ext| ext.action)
}

/// Earliest timestamp (in epoch ms) at which any pending timer is eligible to
/// fire (accounting for retry backoff), or `None` when no timer is pending.
///
/// # Errors
/// Store or lock failure.
pub fn next_due<E: SqlEngine>(host: &DevHost<E>) -> Result<Option<u64>, Refusal> {
    let _epoch = host.definition_read()?;
    let cell = host.cell()?;
    cell.owner()
        .read()
        .next_eligible_timer()
        .map_err(Refusal::host)
}

/// Deliver up to a bounded batch of eligible due action timers at `now`.
///
/// Successful deliveries and terminal stale-instance refusals consume their
/// timer incarnation; retryable failures (such as policy denials or CAS
/// conflicts) leave the timer pending with durable backoff.
///
/// # Errors
/// Store or lock failure outside individual timer delivery refusals.
pub fn run_due<E: SqlEngine>(host: &DevHost<E>, now: LogicalTime) -> Result<DueWork, Refusal> {
    let _epoch = host.definition_read()?;
    let mut cell = host.cell()?;
    cell.advance_to(now);
    let mut work = DueWork {
        timers: 0,
        failed: Vec::new(),
        next: None,
    };
    let due_rows = cell
        .owner()
        .read()
        .eligible_due_timers(now.as_millis(), MAX_DUE_PER_TURN, false)
        .map_err(Refusal::host)?;
    for pending in due_rows {
        let item = due_retry::timer_item(&pending.timer.timer_id);
        let due = match decode_due_timer(&pending) {
            Ok(due) => due,
            Err(refusal) => {
                let _retry = cell
                    .owner()
                    .record_due_failure(
                        &item,
                        pending.commit_seq,
                        now.as_millis(),
                        (STUCK_RETRY_MS, MAX_STUCK_RETRY_MS),
                    )
                    .map_err(Refusal::host)?;
                work.failed.push((pending.timer.timer_id, refusal));
                continue;
            }
        };
        if due.timer.payload.get("type").and_then(RuntimeValue::as_str)
            != Some(ACTION_TIMER_PAYLOAD_TYPE)
        {
            continue;
        }
        match deliver(host, &mut cell, &due, now) {
            Ok(()) => {
                cell.owner().clear_due_retry(&item).map_err(Refusal::host)?;
                work.timers = work.timers.saturating_add(1);
            }
            Err(refusal) => {
                let _retry = cell
                    .owner()
                    .record_due_failure(
                        &item,
                        due.incarnation.0,
                        now.as_millis(),
                        (STUCK_RETRY_MS, MAX_STUCK_RETRY_MS),
                    )
                    .map_err(Refusal::host)?;
                work.failed.push((due.timer.id.0, refusal));
            }
        }
    }
    cell.owner().prune_timer_retries().map_err(Refusal::host)?;
    work.next = cell
        .owner()
        .read()
        .next_eligible_timer()
        .map_err(Refusal::host)?;
    Ok(work)
}

/// Deliver a single due v2 action timer against `cell` at logical time `now`.
///
/// # Errors
/// Refuses early delivery, invalid/forged timer payloads, unauthorized timer
/// principals, or retryable execution failures.
pub(crate) fn deliver<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    due: &DueTimer<RuntimeObject>,
    now: LogicalTime,
) -> Result<(), Refusal> {
    if now < due.timer.due {
        return Err(Refusal::host("action timer delivered before deadline"));
    }
    let delivery = Delivery::read(cell, due)?;
    host.authorizer
        .with_timer_principal(&mut || dispatch(host, cell, &delivery, due, now))
}

fn decode_due_timer(pending: &norn_cell::PendingTimer) -> Result<DueTimer<RuntimeObject>, Refusal> {
    let timer: Timer<RuntimeObject> =
        norn_ir::runtime::decode(&pending.timer.timer).map_err(Refusal::host)?;
    Ok(DueTimer {
        timer,
        incarnation: LedgerSeq(pending.commit_seq),
    })
}

impl<'a> Delivery<'a> {
    /// Require the scheduling transaction to have created the named v2 call record.
    fn read<E: SqlEngine>(
        cell: &ActionCell<E>,
        due: &'a DueTimer<RuntimeObject>,
    ) -> Result<Self, Refusal> {
        let payload = &due.timer.payload;
        if payload.get("type").and_then(RuntimeValue::as_str) != Some(ACTION_TIMER_PAYLOAD_TYPE) {
            return Err(Refusal::host("invalid action timer payload type"));
        }
        let field = |name| {
            payload
                .get(name)
                .and_then(RuntimeValue::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Refusal::host(format!("invalid action timer {name}")))
        };
        let (source, call_id, timer) = (
            field("sourceAction")?,
            field("actionCall")?,
            field("timer")?,
        );
        let Some(RuntimeValue::Object(bound_ids)) = payload.get("ids") else {
            return Err(Refusal::host("missing action timer ids"));
        };
        if bound_ids.is_empty()
            || bound_ids.iter().any(|(name, value)| {
                name.trim().is_empty() || value.as_str().is_none_or(|val| val.trim().is_empty())
            })
            || due.timer.id.0 != format!("{call_id}/timer/{timer}")
            || call_id
                .split_once('/')
                .is_none_or(|(prefix, key)| prefix != source || key.is_empty())
        {
            return Err(Refusal::host("invalid action timer identity or bindings"));
        }
        let receipt = cell
            .owner()
            .read()
            .receipt_at(due.incarnation.0)
            .map_err(Refusal::host)?;
        let scheduled = receipt.is_some_and(|r| {
            r.body.written.iter().any(|row| {
                row.object_type == ACTION_CALL_TYPE && row.key == call_id && row.version == 1
            })
        });
        let record = cell
            .load(&FactKey::new(ACTION_CALL_TYPE, call_id))
            .map_err(Refusal::host)?;
        if !scheduled
            || !record
                .values
                .as_ref()
                .and_then(ActionCallRecord::from_values)
                .is_some_and(|record| {
                    record.action_id == source
                        && record.attribution.effect_kind.as_deref() == Some("v2")
                })
        {
            return Err(Refusal::host("timer was not staged by its v2 source call"));
        }
        let instance_pin = read_instance_pin(payload, bound_ids, due.timer.due)?;
        Ok(Self {
            source,
            timer,
            action: field("action")?,
            ids: bound_ids,
            instance_pin,
        })
    }
}

fn read_instance_pin<'a>(
    payload: &'a RuntimeObject,
    bound_ids: &RuntimeObject,
    due: LogicalTime,
) -> Result<Option<InstancePin<'a>>, Refusal> {
    match payload.get("instancePin") {
        None => Ok(None),
        Some(RuntimeValue::Object(pin)) => {
            let pin_field = |name| {
                pin.get(name)
                    .and_then(RuntimeValue::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| Refusal::host(format!("invalid action timer pin {name}")))
            };
            let parsed = InstancePin {
                binding: pin_field("binding")?,
                object_type: pin_field("objectType")?,
                object_id: pin_field("objectId")?,
                property: pin_field("property")?,
                date: pin_field("date")?,
                timezone: pin_field("timezone")?,
            };
            if bound_ids.get(parsed.binding).and_then(RuntimeValue::as_str)
                != Some(parsed.object_id)
            {
                return Err(Refusal::host(
                    "action timer instance pin does not match bound ids",
                ));
            }
            let expected_due = resolve_next_local_day_start_millis(parsed.date, parsed.timezone)
                .map_err(|_error| {
                    Refusal::host("action timer instance pin has invalid deadline")
                })?;
            if due.as_millis() != expected_due {
                return Err(Refusal::host(
                    "action timer due instant does not match pinned day boundary",
                ));
            }
            Ok(Some(parsed))
        }
        Some(
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)
            | RuntimeValue::Array(_),
        ) => Err(Refusal::host("invalid action timer instancePin")),
    }
}

fn load_retained_actions<E: SqlEngine>(cell: &ActionCell<E>) -> Result<RetainedActions, Refusal> {
    let installed = cell
        .owner()
        .read()
        .installed_definitions(None)
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("no action definitions for timer"))?;
    let artifacts =
        crate::kernel_set::retained_artifacts(&installed.canonical_set).map_err(Refusal::host)?;
    let policy = V2Policy::from_artifacts(&artifacts).map_err(Refusal::host)?;
    let mut actions = Vec::new();
    for envelope in artifacts {
        if envelope.kind() == ArtifactKind::Action {
            let action: ActionRoot = envelope
                .payload
                .to_json_value()
                .decode()
                .map_err(Refusal::host)?;
            actions.push((envelope, action));
        }
    }
    Ok(RetainedActions {
        version: installed.version,
        receipt_sha256: installed.receipt_sha256,
        actions,
        policy,
    })
}

fn dispatch<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    delivery: &Delivery<'_>,
    due: &DueTimer<RuntimeObject>,
    now: LogicalTime,
) -> Result<(), Refusal> {
    host.authorizer.authorize(&AccessRequest {
        scope: host.scope(),
        actor: Some(TIMER_PRINCIPAL),
        operation: Operation::CallAction(delivery.action.to_owned()),
    })?;
    let retained = load_retained_actions(cell)?;
    if host
        .authorizer
        .authority_version()
        .is_some_and(|v| v != retained.version)
        || host
            .authorizer
            .authority_identity()
            .is_some_and(|(ver, receipt)| {
                ver != retained.version || receipt != retained.receipt_sha256
            })
    {
        return Err(Refusal::host("timer action authority is stale"));
    }
    let (_, source_action) = retained
        .actions
        .iter()
        .find(|(_, act)| act.action_id == delivery.source)
        .ok_or_else(|| Refusal::host("timer source action is not installed"))?;
    verify_source_timer(source_action, delivery)?;
    let (artifact, action) = retained
        .actions
        .iter()
        .find(|(_, act)| act.action_id == delivery.action)
        .ok_or_else(|| Refusal::host("timer target is not installed"))?;
    let contract =
        v2_contract(action).ok_or_else(|| Refusal::host("timer target is not a v2 action"))?;
    verify_target_binding(&contract, delivery)?;
    let kernel_call = build_timer_call(host, (artifact, action, &contract), (delivery, due), now)?;
    commit_timer_delivery(
        host,
        cell,
        (delivery, due),
        &retained,
        (action, &contract, &kernel_call),
    )
}

fn build_timer_call<'a, E: SqlEngine>(
    host: &DevHost<E>,
    (artifact, action, contract): (&'a ArtifactEnvelope, &'a ActionRoot, &ActionContractV2),
    (delivery, due): (&Delivery<'_>, &DueTimer<RuntimeObject>),
    now: LogicalTime,
) -> Result<ActionCall<'a>, Refusal> {
    let bound_ids = contract
        .bindings
        .iter()
        .filter_map(|binding| {
            delivery
                .ids
                .get(&binding.name)
                .map(|value| (binding.name.clone(), value.clone()))
        })
        .collect();
    let input = RuntimeObject::from([("ids".to_owned(), RuntimeValue::Object(bound_ids))]);
    let digest = norn_ir::canonical::domain_hash_hex(
        b"norn.action.timer/v1\0",
        &(&due.timer.id.0, due.incarnation.0),
    )
    .map_err(Refusal::host)?;
    let key = format!("{TIMER_KEY_PREFIX}{digest}");
    let scope = BTreeMap::from([
        ("orgId".to_owned(), host.scope().org_id.clone()),
        (
            "environmentId".to_owned(),
            host.scope().environment_id.clone(),
        ),
    ]);
    Ok(ActionCall {
        action,
        action_artifact_id: &artifact.artifact_id,
        action_version: &artifact.version,
        scope,
        actor: TIMER_PRINCIPAL.to_owned(),
        approved_intent: None,
        input,
        idempotency_key: key.clone(),
        object_type: None,
        turn: DecisionTurn {
            id: key,
            now,
            world: World::Main,
            consumes: Some(due.consumed()),
        },
        trace: None,
    })
}

fn verify_source_timer(source_action: &ActionRoot, delivery: &Delivery<'_>) -> Result<(), Refusal> {
    let (timer_spec, source_tz) = v2_timer_spec(source_action, delivery.timer, delivery.action)
        .ok_or_else(|| Refusal::host("timer target is not declared by source action"))?;
    match (timer_spec.schedule(), &delivery.instance_pin) {
        (Ok(ActionTimerSchedule::After(_)), None) => Ok(()),
        (
            Ok(ActionTimerSchedule::At(ActionTimerDeadline::NextLocalDayStart {
                binding,
                property,
                timezone,
            })),
            Some(pin),
        ) => {
            let expected_tz = timezone
                .as_deref()
                .or(source_tz.as_deref())
                .unwrap_or("UTC");
            if pin.binding != binding
                || pin.property != property.as_str()
                || pin.timezone != expected_tz
            {
                return Err(Refusal::host(
                    "timer schedule does not match source action declaration",
                ));
            }
            Ok(())
        }
        (Ok(ActionTimerSchedule::After(_)), Some(_))
        | (Ok(ActionTimerSchedule::At(_)), None)
        | (Err(_), None | Some(_)) => Err(Refusal::host(
            "timer schedule does not match source action declaration",
        )),
    }
}

fn verify_target_binding(
    contract: &ActionContractV2,
    delivery: &Delivery<'_>,
) -> Result<(), Refusal> {
    if let Some(pin) = &delivery.instance_pin
        && !contract.bindings.iter().any(|binding| {
            binding.name == pin.binding
                && binding.object_type.as_str() == pin.object_type
                && binding.mode != BindingMode::Produce
        })
    {
        return Err(Refusal::host(
            "timer instance pin does not match target action binding",
        ));
    }
    Ok(())
}

fn commit_timer_delivery<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    (delivery, due): (&Delivery<'_>, &DueTimer<RuntimeObject>),
    retained: &RetainedActions,
    (action, contract, kernel_call): (&ActionRoot, &ActionContractV2, &ActionCall<'_>),
) -> Result<(), Refusal> {
    let model = cell.owner().model().clone();
    let catalog = model
        .type_catalog()
        .with_governing_laws(model.law_artifacts());
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
    );
    cell.with_definitions_version(retained.version, |cell| {
        let head = cell
            .owner()
            .read()
            .head_commit_seq()
            .map_err(Refusal::host)?;
        if let Some(pin) = &delivery.instance_pin
            && let Some(code) =
                check_instance_pin(cell, (action, contract, kernel_call), &authority, pin)?
        {
            return cell
                .commit_timer_refusal(due, head, delivery.action, code)
                .map(|_receipt| ())
                .map_err(|error| Refusal::from_commit_host_error(&error));
        }
        match commit_action(cell, &catalog, kernel_call, &authority) {
            Ok(ActionOutcome::Committed { .. }) => Ok(()),
            Ok(ActionOutcome::Replayed { .. }) => {
                Err(Refusal::host("timer call key already committed"))
            }
            Err(ActionRefusal::V2Domain {
                category: RefusalCategory::Precondition | RefusalCategory::Conflict,
                refusal,
            }) if is_terminal_timer_refusal(&refusal) => cell
                .commit_timer_refusal(due, head, delivery.action, &refusal.code)
                .map(|_receipt| ())
                .map_err(|error| Refusal::from_commit_host_error(&error)),
            Err(error) => Err(action_refusal_to_host(error)),
        }
    })
    .map_err(Refusal::host)?
}

/// Authorize the timer principal against the pinned instance, then detect
/// whether that instance is missing or its deadline property has been
/// superseded by a newer update/replacement.
fn check_instance_pin<E: SqlEngine>(
    cell: &ActionCell<E>,
    (action, contract, kernel_call): (&ActionRoot, &ActionContractV2, &ActionCall<'_>),
    authority: &KernelAuthorizer<'_>,
    pin: &InstancePin<'_>,
) -> Result<Option<&'static str>, Refusal> {
    let key = FactKey::new(pin.object_type, pin.object_id);
    let state = cell.load(&key).map_err(Refusal::host)?;
    let primary = BindingMode::PRIMARY_ORDER
        .into_iter()
        .find_map(|mode| {
            contract
                .bindings
                .iter()
                .find(|binding| binding.mode == mode)
        })
        .map(|binding| binding.name.as_str());
    let authz = if primary == Some(pin.binding) {
        authority.authorize(&ActionAuthzRequest {
            action,
            scope: &kernel_call.scope,
            actor: TIMER_PRINCIPAL,
            input: &kernel_call.input,
            target: &key,
            target_values: state.values.as_ref(),
        })
    } else {
        let reader = ActionRoot {
            slice_read_policy: SliceReadPolicy::ExplicitGrant,
            ..action.clone()
        };
        authority.authorize_read(&ActionReadAuthzRequest {
            action: &reader,
            scope: &kernel_call.scope,
            actor: TIMER_PRINCIPAL,
            input: &kernel_call.input,
            declared_type: &key.object_type,
            target: &key,
            target_values: state.values.as_ref(),
        })
    };
    if let Err(denial) = authz {
        let err: ActionRefusal<norn_cell::CellError> = match denial {
            ActionDenial::Invisible => ActionRefusal::TargetNotFound,
            ActionDenial::Forbidden { reason } => ActionRefusal::PermissionDenied { reason },
        };
        return Err(action_refusal_to_host(err));
    }
    if !state.exists() {
        return Ok(Some("timer.instance_missing"));
    }
    let current_date = state
        .values
        .as_ref()
        .and_then(|values| values.get(pin.property))
        .and_then(RuntimeValue::as_str);
    if current_date != Some(pin.date) {
        return Ok(Some("timer.deadline_superseded"));
    }
    Ok(None)
}

/// Whether a v2 domain refusal permanently resolves a timer delivery (as
/// opposed to transient host/CAS errors, policy denials, or incomplete law
/// evidence that must retry).
#[must_use]
fn is_terminal_timer_refusal(refusal: &norn_kernel::Refusal) -> bool {
    if matches!(
        refusal.code.as_str(),
        "claim.already_consumed" | "claim.missing" | "lifecycle.transition"
    ) {
        return true;
    }
    refusal.reason.is_some()
        && !matches!(
            refusal.code.as_str(),
            "law.evidence_missing" | "law.needs_approval"
        )
}

fn action_refusal_to_host(error: ActionRefusal<norn_cell::CellError>) -> Refusal {
    if let Some(refusal) = Refusal::from_action_host_error(&error) {
        return refusal;
    }
    match error {
        ActionRefusal::PermissionDenied { reason } => Refusal::new(
            StatusCode::FORBIDDEN,
            crate::refusal::codes::AUTHZ_DENIED,
            "the action timer is not authorized",
            reason,
        ),
        ActionRefusal::TargetNotFound => Refusal::new(
            StatusCode::NOT_FOUND,
            crate::refusal::codes::OBJECT_NOT_FOUND,
            "the action timer target was not found",
            "the target object does not exist or is invisible",
        ),
        ActionRefusal::V2Domain { refusal, .. } => Refusal::from_kernel(*refusal, false),
        ActionRefusal::MissingScope { .. }
        | ActionRefusal::UnsupportedEffect { .. }
        | ActionRefusal::InvalidInput { .. }
        | ActionRefusal::SliceObjectMissing { .. }
        | ActionRefusal::StalePreconditionRead { .. }
        | ActionRefusal::ApprovedIntentChanged
        | ActionRefusal::IdempotencyConflict { .. }
        | ActionRefusal::ReceiptRefused { .. }
        | ActionRefusal::V2Refused { .. }
        | ActionRefusal::Decision(_) => Refusal::host(error),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use norn_cell::engine::{NativeEngine, SqlEngine};
    use norn_cell::{HostStore, StoreOptions};
    use norn_ir::{ArtifactEnvelope, RuntimeObject, RuntimeValue};
    use norn_kernel::{
        ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome, ActionReadAuthzRequest,
        ActionReadTypeAuthzRequest, DecisionTurn, LogicalTime, World, commit_action,
    };
    use serde_json::{Value, json};

    use super::{
        STUCK_RETRY_MS, TIMER_PRINCIPAL, action_refusal_to_host, load_retained_actions, next_due,
        run_due,
    };
    use crate::action_cell::admitted_store_on;
    use crate::authz::{AccessRequest, Authorizer, KernelAuthorizer, read_denied};
    use crate::host::DevHost;
    use crate::kernel_set::prepare_action_model_for;
    use crate::refusal::Refusal;
    use crate::scope::demo_scope;

    type Checked = Result<(), Box<dyn std::error::Error>>;

    fn refused(Refusal { code, message, .. }: Refusal) -> Box<dyn std::error::Error> {
        format!("{code}: {message}").into()
    }

    struct Floor;

    impl Authorizer for Floor {
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            request.actor.map(|_| ()).ok_or_else(read_denied)
        }
        fn action(&self, _request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
        fn action_read(&self, _request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
        fn action_read_type(
            &self,
            _request: &ActionReadTypeAuthzRequest<'_>,
        ) -> Result<(), ActionDenial> {
            Ok(())
        }
        fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
            Some(norn_cell::flow_run::RunStarter {
                accountable_person: Some(actor.to_owned()),
                subject: actor.to_owned(),
                actor_kind: "user".into(),
                roles: vec!["clerk".into()],
                role_table: "passes.ops".into(),
            })
        }
    }

    struct ToggleTimerAuthz {
        deny_timer: Arc<AtomicBool>,
    }

    impl Authorizer for ToggleTimerAuthz {
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            if request.actor == Some(TIMER_PRINCIPAL) && self.deny_timer.load(Ordering::Acquire) {
                return Err(read_denied());
            }
            Floor.authorize(request)
        }
        fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            if request.actor == TIMER_PRINCIPAL && self.deny_timer.load(Ordering::Acquire) {
                return Err(ActionDenial::Forbidden {
                    reason: "timer_policy_denied".to_owned(),
                });
            }
            Floor.action(request)
        }
        fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Floor.action_read(request)
        }
        fn action_read_type(
            &self,
            request: &ActionReadTypeAuthzRequest<'_>,
        ) -> Result<(), ActionDenial> {
            Floor.action_read_type(request)
        }
        fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
            Floor.verified_principal(actor)
        }
    }

    fn test_host<A: Authorizer + 'static>(
        store: HostStore<NativeEngine>,
        authz: A,
    ) -> Result<DevHost<NativeEngine>, Box<dyn std::error::Error>> {
        DevHost::from_store(store, demo_scope(), |cmd| cmd.payload.clone())
            .map(|host| host.with_authorizer(authz))
            .map_err(refused)
    }

    fn invoke_input<E: SqlEngine>(
        host: &DevHost<E>,
        actor: &str,
        action_id: &str,
        key: &str,
        ids: &Value,
        input: &Value,
        now: u64,
    ) -> Result<ActionOutcome, Refusal> {
        let mut cell = host.cell()?;
        cell.advance_to(LogicalTime::from_millis(now));
        let retained = load_retained_actions::<E>(&cell)?;
        let (artifact, action) = retained
            .actions
            .iter()
            .find(|(_, act)| act.action_id == action_id)
            .ok_or_else(|| Refusal::host("action not installed"))?;
        let raw_input: RuntimeObject =
            serde_json::from_value(json!({"ids": ids, "input": input})).map_err(Refusal::host)?;
        let scope = BTreeMap::from([
            ("orgId".to_owned(), host.scope().org_id.clone()),
            (
                "environmentId".to_owned(),
                host.scope().environment_id.clone(),
            ),
        ]);
        let call = ActionCall {
            action,
            action_artifact_id: &artifact.artifact_id,
            action_version: &artifact.version,
            scope,
            actor: actor.to_owned(),
            approved_intent: None,
            input: raw_input,
            idempotency_key: key.to_owned(),
            object_type: None,
            turn: DecisionTurn {
                id: format!("{action_id}/{key}"),
                now: LogicalTime::from_millis(now),
                world: World::Main,
                consumes: None,
            },
            trace: None,
        };
        let model = cell.owner().model().clone();
        let catalog = model
            .type_catalog()
            .with_governing_laws(model.law_artifacts());
        let authority = KernelAuthorizer(
            host.authorizer.as_ref(),
            host.scope(),
            Some(&retained.policy),
        );
        cell.with_definitions_version(retained.version, |cell| {
            commit_action(cell, &catalog, &call, &authority).map_err(action_refusal_to_host)
        })
        .map_err(Refusal::host)?
    }

    fn status_write_rule(action_id: &str, binding: &str, value: &str) -> Value {
        let slice = if binding == "pass" && action_id == "passes.issue" {
            json!([])
        } else if action_id == "passes.replace" {
            json!([{"key": "triggerObject", "name": "old", "objectType": "passes.DayPass"}])
        } else {
            json!([{"key": "triggerObject", "name": binding, "objectType": "passes.DayPass"}])
        };
        json!({
            "binding": binding,
            "objectType": "passes.DayPass",
            "property": "status",
            "rule": {
                "output": {"kind": "enum", "values": ["active", "cancelled", "expired", "redeemed", "replaced"]},
                "params": {},
                "program": {
                    "body": {
                        "lets": [{
                            "id": 0,
                            "op": {"kind": "const", "value": {"kind": "enum", "value": value}},
                            "ty": {"kind": "enum", "values": [value]}
                        }],
                        "result": 0
                    },
                    "params": []
                },
                "ruleId": format!("{action_id}.write.{binding}.status"),
                "ruleVersion": "3",
                "slice": slice
            }
        })
    }

    fn valid_through_write_rule(action_id: &str, slice: &Value) -> Value {
        json!({
            "binding": "pass",
            "objectType": "passes.DayPass",
            "property": "valid_through",
            "rule": {
                "output": {"kind": "date"},
                "params": {"valid_through": {"kind": "date"}},
                "program": {
                    "body": {
                        "lets": [{
                            "id": 0,
                            "op": {"kind": "param", "param": 0},
                            "ty": {"kind": "date"}
                        }],
                        "result": 0
                    },
                    "params": [{"name": "valid_through", "ty": {"kind": "date"}}]
                },
                "ruleId": format!("{action_id}.write.pass.valid_through"),
                "ruleVersion": "3",
                "slice": slice
            }
        })
    }

    fn day_pass_envelope(
        artifact_id: &str,
        kind: &str,
        namespace: &str,
        name: &str,
        version: &str,
        payload: &Value,
    ) -> Value {
        json!({
            "artifactId": artifact_id,
            "dependencies": [],
            "irVersion": "0.1",
            "kind": kind,
            "lifecycle": "draft",
            "name": name,
            "namespace": namespace,
            "payload": payload,
            "provenance": {"source": "authoring_sdk", "sourcePath": "crates/norn-api/src/actions/timers.rs"},
            "scope": {"environmentId": "dev", "orgId": "org_demo"},
            "version": version
        })
    }

    fn day_pass_entity_doc(timezone: &str) -> Value {
        let states = ["active", "cancelled", "expired", "redeemed", "replaced"];
        day_pass_envelope(
            "passes.DayPass.entity",
            "entity",
            "passes",
            "DayPass",
            "1.0.0",
            &json!({
                "entityVersion": "2.0",
                "extensions": {
                    "norn.v2/1.0.0": {
                        "object": {
                            "consumption": "affine",
                            "implements": ["commerce.SalesOrder"],
                            "lifecycle": {"initial": "active", "states": states},
                            "name": "passes.DayPass",
                            "properties": {
                                "status": {"type": {"kind": "enum", "values": states}},
                                "valid_through": {"type": {"kind": "date"}}
                            },
                            "scope": ["org", "environment"],
                            "timezone": timezone,
                            "version": "1.0.0"
                        }
                    }
                },
                "objectType": {
                    "consumption": "affine",
                    "implements": ["commerce.SalesOrder"],
                    "lifecycles": [{
                        "initial": ["active"],
                        "property": "status",
                        "terminal": ["cancelled", "expired", "redeemed", "replaced"],
                        "transitions": [
                            {"from": ["active"], "id": "cancel", "to": "cancelled"},
                            {"from": ["active"], "id": "expire", "to": "expired"},
                            {"from": ["active"], "id": "redeem", "to": "redeemed"},
                            {"from": ["active"], "id": "replace", "to": "replaced"}
                        ]
                    }],
                    "name": "passes.DayPass",
                    "properties": [
                        {"id": "status", "type": {"kind": "enum", "values": [{"value": "active"}, {"value": "cancelled"}, {"value": "expired"}, {"value": "redeemed"}, {"value": "replaced"}]}},
                        {"id": "valid_through", "type": {"kind": "date"}}
                    ]
                }
            }),
        )
    }

    fn day_pass_action_doc(
        name: &str,
        input_schema: &Value,
        writes_decl: &Value,
        v2_action: &Value,
    ) -> Value {
        let action_id = format!("passes.{name}");
        day_pass_envelope(
            &format!("{action_id}.action"),
            "action",
            "passes",
            name,
            "1.0.0",
            &json!({
                "access": {"artifactId": "passes.ops.policy", "version": "1.0.0"},
                "actionId": action_id,
                "extensions": {"norn.v2/1.0.0": {"action": v2_action}},
                "idempotent": false,
                "inputSchema": input_schema,
                "ledgered": true,
                "outputSchema": {"additionalProperties": false, "properties": {}, "type": "object"},
                "scopeRequired": ["orgId", "environmentId"],
                "writes": writes_decl
            }),
        )
    }

    fn day_pass_policy_doc(timezone: &str) -> Value {
        day_pass_envelope(
            "passes.ops.policy",
            "policy",
            "passes",
            "ops",
            "1.0.0",
            &json!({
                "accessVersion": "0.1",
                "extensions": {
                    "norn.v2/1.0.0": {
                        "access": {"policyId": "passes.ops", "roles": ["clerk"], "version": "1.0.0"},
                        "declared": true,
                        "domain": {"access": "passes.ops", "namespace": "passes", "scope": ["org", "environment"], "timezone": timezone, "version": "1.0.0"}
                    }
                },
                "policyId": "passes.ops",
                "rules": [
                    {"actions": ["passes.issue"], "allOf": [{"role": {"anyOf": ["clerk"]}}], "resourceType": "passes.DayPass", "ruleId": "issue", "scope": {"dimensions": ["org", "environment"]}},
                    {"actions": ["passes.expire"], "allOf": [{"role": {"anyOf": ["clerk", "norn.timer"]}}], "resourceType": "passes.DayPass", "ruleId": "expire", "scope": {"dimensions": ["org", "environment"]}},
                    {"actions": ["passes.redeem"], "allOf": [{"role": {"anyOf": ["clerk"]}}], "resourceType": "passes.DayPass", "ruleId": "redeem", "scope": {"dimensions": ["org", "environment"]}},
                    {"actions": ["passes.cancel"], "allOf": [{"role": {"anyOf": ["clerk"]}}], "resourceType": "passes.DayPass", "ruleId": "cancel", "scope": {"dimensions": ["org", "environment"]}},
                    {"actions": ["passes.renew"], "allOf": [{"role": {"anyOf": ["clerk"]}}], "resourceType": "passes.DayPass", "ruleId": "renew", "scope": {"dimensions": ["org", "environment"]}},
                    {"actions": ["passes.replace"], "allOf": [{"role": {"anyOf": ["clerk"]}}], "resourceType": "passes.DayPass", "ruleId": "replace", "scope": {"dimensions": ["org", "environment"]}},
                    {"actions": ["norn.read"], "allOf": [{"role": {"anyOf": ["clerk", "norn.timer"]}}], "resourceType": "passes.DayPass", "ruleId": "read_DayPass", "scope": {"dimensions": ["org", "environment"]}}
                ]
            }),
        )
    }

    fn day_pass_simple_action(
        name: &str,
        mode: &str,
        status: &str,
        timezone: &str,
        schema: &Value,
    ) -> Value {
        let action_id = format!("passes.{name}");
        day_pass_action_doc(
            name,
            schema,
            &json!([{"change": "modified", "entityKind": "passes.DayPass"}]),
            &json!({
                "access": "passes.ops",
                "contract": {"actionId": action_id, "actionVersion": "2", "bindings": [{"mode": mode, "name": "pass", "objectType": "passes.DayPass"}]},
                "scope": ["org", "environment"],
                "slice": [{"key": "triggerObject", "name": "pass", "objectType": "passes.DayPass"}],
                "timezone": timezone,
                "writes": [status_write_rule(&action_id, "pass", status)]
            }),
        )
    }

    fn day_pass_timer_actions(timezone: &str) -> Vec<Value> {
        let timer = json!([{
            "id": "day_end_expire",
            "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"},
            "action": "passes.expire"
        }]);
        let pass_date_schema = json!({
            "additionalProperties": false,
            "properties": {
                "ids": {"additionalProperties": false, "properties": {"pass": {"type": "string"}}, "required": ["pass"], "type": "object"},
                "input": {"additionalProperties": false, "properties": {"valid_through": {"type": "string"}}, "required": ["valid_through"], "type": "object"}
            },
            "required": ["ids", "input"],
            "type": "object"
        });
        let replace_schema = json!({
            "additionalProperties": false,
            "properties": {
                "ids": {"additionalProperties": false, "properties": {"old": {"type": "string"}, "pass": {"type": "string"}}, "required": ["old", "pass"], "type": "object"},
                "input": {"additionalProperties": false, "properties": {"valid_through": {"type": "string"}}, "required": ["valid_through"], "type": "object"}
            },
            "required": ["ids", "input"],
            "type": "object"
        });
        let issue = day_pass_action_doc(
            "issue",
            &pass_date_schema,
            &json!([{"change": "created", "entityKind": "passes.DayPass"}]),
            &json!({
                "access": "passes.ops",
                "contract": {"actionId": "passes.issue", "actionVersion": "2", "bindings": [{"mode": "produce", "name": "pass", "objectType": "passes.DayPass"}]},
                "inputSchema": {"valid_through": {"kind": "date"}},
                "scope": ["org", "environment"],
                "slice": [],
                "timers": timer,
                "timezone": timezone,
                "writes": [status_write_rule("passes.issue", "pass", "active"), valid_through_write_rule("passes.issue", &json!([]))]
            }),
        );
        let renew = day_pass_action_doc(
            "renew",
            &pass_date_schema,
            &json!([{"change": "modified", "entityKind": "passes.DayPass"}]),
            &json!({
                "access": "passes.ops",
                "contract": {"actionId": "passes.renew", "actionVersion": "2", "bindings": [{"mode": "pin", "name": "pass", "objectType": "passes.DayPass"}]},
                "inputSchema": {"valid_through": {"kind": "date"}},
                "scope": ["org", "environment"],
                "slice": [{"key": "triggerObject", "name": "pass", "objectType": "passes.DayPass"}],
                "timers": timer,
                "timezone": timezone,
                "writes": [valid_through_write_rule("passes.renew", &json!([{"key": "triggerObject", "name": "pass", "objectType": "passes.DayPass"}]))]
            }),
        );
        let replace = day_pass_action_doc(
            "replace",
            &replace_schema,
            &json!([{"change": "created", "entityKind": "passes.DayPass"}, {"change": "modified", "entityKind": "passes.DayPass"}]),
            &json!({
                "access": "passes.ops",
                "contract": {"actionId": "passes.replace", "actionVersion": "2", "bindings": [{"mode": "consume", "name": "old", "objectType": "passes.DayPass"}, {"mode": "produce", "name": "pass", "objectType": "passes.DayPass"}]},
                "inputSchema": {"valid_through": {"kind": "date"}},
                "scope": ["org", "environment"],
                "slice": [{"key": "triggerObject", "name": "old", "objectType": "passes.DayPass"}],
                "timers": timer,
                "timezone": timezone,
                "writes": [status_write_rule("passes.replace", "old", "replaced"), status_write_rule("passes.replace", "pass", "active"), valid_through_write_rule("passes.replace", &json!([{"key": "triggerObject", "name": "old", "objectType": "passes.DayPass"}]))]
            }),
        );
        vec![issue, renew, replace]
    }

    fn day_pass_documents(timezone: &str) -> Vec<Value> {
        let pass_only_schema = json!({
            "additionalProperties": false,
            "properties": {
                "ids": {"additionalProperties": false, "properties": {"pass": {"type": "string"}}, "required": ["pass"], "type": "object"},
                "input": {"additionalProperties": false, "properties": {}, "required": [], "type": "object"}
            },
            "required": ["ids"],
            "type": "object"
        });
        let mut docs = vec![
            day_pass_entity_doc(timezone),
            day_pass_simple_action("expire", "consume", "expired", timezone, &pass_only_schema),
            day_pass_simple_action("redeem", "consume", "redeemed", timezone, &pass_only_schema),
            day_pass_simple_action("cancel", "pin", "cancelled", timezone, &pass_only_schema),
        ];
        docs.extend(day_pass_timer_actions(timezone));
        docs.push(day_pass_policy_doc(timezone));
        docs.push(day_pass_envelope(
            "commerce.SalesOrder.entity",
            "entity",
            "commerce",
            "SalesOrder",
            "0.1.0",
            &json!({
                "entityVersion": "2.0",
                "extensions": {"norn.v2/1.0.0": {"synthesizedStub": true}},
                "interface": {"name": "commerce.SalesOrder"}
            }),
        ));
        docs
    }

    fn assert_pass_status<E: SqlEngine>(host: &DevHost<E>, id: &str, want: &str) -> Checked {
        let row = host
            .host_object("passes.DayPass", id)
            .map_err(refused)?
            .ok_or(id)?;
        assert_eq!(
            row.get("status").and_then(RuntimeValue::as_str),
            Some(want),
            "{id}"
        );
        Ok(())
    }

    fn assert_day_boundary_case(timezone: &str, valid_through: &str, expected_due: u64) -> Checked {
        let documents = day_pass_documents(timezone);
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.clone().into())?;
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("day-boundary.sqlite");
        let engine = NativeEngine::open(&db_path, StoreOptions::default())?;
        let store = admitted_store_on(engine, &documents, |model| {
            prepare_action_model_for(model, &artifacts)
        });
        let model = store.model().clone();
        let host = test_host(store, Floor)?;

        let issued_at = expected_due.checked_sub(3_600_000).ok_or("underflow")?;
        let ids = json!({"pass": "p1"});
        let input = json!({"valid_through": valid_through});
        let first = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-issue",
            &ids,
            &input,
            issued_at,
        )
        .map_err(refused)?;
        assert!(matches!(first, ActionOutcome::Committed { .. }));
        assert_eq!(next_due(&host).map_err(refused)?, Some(expected_due));

        // Idempotent replay does not alter or duplicate the scheduled timer.
        let replay = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-issue",
            &ids,
            &input,
            issued_at,
        )
        .map_err(refused)?;
        assert!(matches!(replay, ActionOutcome::Replayed { .. }));
        assert_eq!(next_due(&host).map_err(refused)?, Some(expected_due));

        // Restart from SQLite on disk preserves the exact persisted absolute instant.
        drop(host);
        let reopened = HostStore::open(&db_path, model, StoreOptions::default())?;
        let host = test_host(reopened, Floor)?;
        assert_eq!(next_due(&host).map_err(refused)?, Some(expected_due));

        // 1ms before the boundary must NOT expire.
        let just_before = expected_due.checked_sub(1).ok_or("underflow")?;
        let early = run_due(&host, LogicalTime::from_millis(just_before)).map_err(refused)?;
        assert_eq!((early.timers, early.next), (0, Some(expected_due)));
        assert_pass_status(&host, "p1", "active")?;

        // At the exact boundary instant, the unused pass expires atomically.
        let work = run_due(&host, LogicalTime::from_millis(expected_due)).map_err(refused)?;
        assert!(
            work.failed.is_empty(),
            "{timezone}/{valid_through}: {:?}",
            work.failed
        );
        assert_eq!((work.timers, work.next), (1, None));
        assert_eq!(
            run_due(&host, LogicalTime::from_millis(expected_due))
                .map_err(refused)?
                .timers,
            0
        );
        assert_pass_status(&host, "p1", "expired")
    }

    #[test]
    fn day_boundary_issuance_replay_restart_and_expiry_across_timezones_and_dst() -> Checked {
        let cases = [
            // Normal non-UTC local day boundary (EDT -04:00)
            ("America/New_York", "2026-06-15", 1_781_582_400_000_u64),
            // DST spring-forward skipped midnight (00:00 CST -> 01:00 CDT)
            ("America/Havana", "2026-03-07", 1_772_946_000_000_u64),
            // DST spring-forward skipped midnight in Brazil (2018-11-04 00:00 -> 01:00)
            ("America/Sao_Paulo", "2018-11-03", 1_541_300_400_000_u64),
            // DST fall-back repeated midnight (01:00 CDT -> 00:00 CST)
            ("America/Havana", "2026-10-31", 1_793_505_600_000_u64),
        ];
        for (timezone, valid_through, expected_due) in cases {
            assert_day_boundary_case(timezone, valid_through, expected_due)?;
        }
        Ok(())
    }

    fn setup_stale_day_passes<E: SqlEngine>(host: &DevHost<E>, t0: u64, day1_due: u64) -> Checked {
        for (key, id) in [
            ("k-issue-consumed", "p_consumed"),
            ("k-issue-cancelled", "p_cancelled"),
            ("k-issue-old", "p_old"),
            ("k-issue-renewed", "p_renewed"),
        ] {
            let _outcome = invoke_input(
                host,
                "clerk",
                "passes.issue",
                key,
                &json!({"pass": id}),
                &json!({"valid_through": "2026-06-15"}),
                t0,
            )
            .map_err(refused)?;
        }
        let _outcome = invoke_input(
            host,
            "clerk",
            "passes.cancel",
            "k-cancel",
            &json!({"pass": "p_cancelled"}),
            &json!({}),
            t0.checked_add(1_000).ok_or("overflow")?,
        )
        .map_err(refused)?;
        let _outcome = invoke_input(
            host,
            "clerk",
            "passes.replace",
            "k-replace",
            &json!({"old": "p_old", "pass": "p_new"}),
            &json!({"valid_through": "2026-06-16"}),
            t0.checked_add(2_000).ok_or("overflow")?,
        )
        .map_err(refused)?;
        let _outcome = invoke_input(
            host,
            "clerk",
            "passes.renew",
            "k-renew",
            &json!({"pass": "p_renewed"}),
            &json!({"valid_through": "2026-06-16"}),
            t0.checked_add(3_000).ok_or("overflow")?,
        )
        .map_err(refused)?;
        let _outcome = invoke_input(
            host,
            "clerk",
            "passes.redeem",
            "k-redeem",
            &json!({"pass": "p_consumed"}),
            &json!({}),
            day1_due.checked_sub(1).ok_or("underflow")?,
        )
        .map_err(refused)?;
        Ok(())
    }

    #[test]
    fn day_boundary_stale_delivery_refuses_consumed_cancelled_and_replaced_instances() -> Checked {
        let documents = day_pass_documents("America/New_York");
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.clone().into())?;
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("day-boundary-stale.sqlite");
        let engine = NativeEngine::open(&db_path, StoreOptions::default())?;
        let store = admitted_store_on(engine, &documents, |model| {
            prepare_action_model_for(model, &artifacts)
        });
        let model = store.model().clone();
        let host = test_host(store, Floor)?;

        let day1_due = 1_781_582_400_000_u64; // 2026-06-16T04:00:00Z (after 2026-06-15 EDT)
        let day2_due = 1_781_668_800_000_u64; // 2026-06-17T04:00:00Z (after 2026-06-16 EDT)
        let t0 = day1_due.checked_sub(7_200_000).ok_or("underflow")?;
        setup_stale_day_passes(&host, t0, day1_due)?;

        let before_day1 = host.verified_head().map_err(refused)?;
        let work1 = run_due(&host, LogicalTime::from_millis(day1_due)).map_err(refused)?;
        assert!(work1.failed.is_empty(), "{:?}", work1.failed);
        assert_eq!((work1.timers, work1.next), (4, Some(day2_due)));

        for (id, want) in [
            ("p_consumed", "redeemed"),
            ("p_cancelled", "cancelled"),
            ("p_old", "replaced"),
            ("p_new", "active"),
            ("p_renewed", "active"),
        ] {
            assert_pass_status(&host, id, want)?;
        }

        drop(host);
        let reopened = HostStore::open(&db_path, model, StoreOptions::default())?;
        let events = reopened.read().ledger_page(before_day1.seq, 10)?;
        let codes: Vec<&str> = events
            .iter()
            .filter_map(|entry| entry.event.get("code").and_then(RuntimeValue::as_str))
            .collect();
        assert_eq!(codes.len(), 4, "{codes:?}");
        assert!(codes.contains(&"claim.already_consumed"), "{codes:?}");
        assert!(codes.contains(&"lifecycle.transition"), "{codes:?}");
        assert!(codes.contains(&"timer.deadline_superseded"), "{codes:?}");

        let host = test_host(reopened, Floor)?;
        let work2 = run_due(&host, LogicalTime::from_millis(day2_due)).map_err(refused)?;
        assert!(work2.failed.is_empty(), "{:?}", work2.failed);
        assert_eq!((work2.timers, work2.next), (2, None));
        for id in ["p_new", "p_renewed"] {
            assert_pass_status(&host, id, "expired")?;
        }
        Ok(())
    }

    #[test]
    fn day_boundary_timer_preserves_policy_denial_and_retries_after_grant() -> Checked {
        let documents = day_pass_documents("America/New_York");
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.clone().into())?;
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("day-boundary-policy.sqlite");
        let engine = NativeEngine::open(&db_path, StoreOptions::default())?;
        let store = admitted_store_on(engine, &documents, |model| {
            prepare_action_model_for(model, &artifacts)
        });
        let deny_timer = Arc::new(AtomicBool::new(true));
        let authz = ToggleTimerAuthz {
            deny_timer: Arc::clone(&deny_timer),
        };
        let host = test_host(store, authz)?;

        let due = 1_781_582_400_000_u64; // 2026-06-16T04:00:00Z
        let issued_at = due.checked_sub(3_600_000).ok_or("underflow")?;
        let _outcome = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-policy",
            &json!({"pass": "p_policy"}),
            &json!({"valid_through": "2026-06-15"}),
            issued_at,
        )
        .map_err(refused)?;

        // Policy denial must NOT consume the timer; it stays pending with retry backoff.
        let denied = run_due(&host, LogicalTime::from_millis(due)).map_err(refused)?;
        assert_eq!(
            (denied.timers, denied.failed.len(), denied.next),
            (
                0,
                1,
                Some(due.checked_add(STUCK_RETRY_MS).ok_or("overflow")?)
            )
        );
        assert_pass_status(&host, "p_policy", "active")?;

        // Once policy allows delivery, the retry succeeds and expires the pass.
        deny_timer.store(false, Ordering::Release);
        let retried = run_due(
            &host,
            LogicalTime::from_millis(due.checked_add(STUCK_RETRY_MS).ok_or("overflow")?),
        )
        .map_err(refused)?;
        assert!(retried.failed.is_empty(), "{:?}", retried.failed);
        assert_eq!((retried.timers, retried.next), (1, None));
        assert_pass_status(&host, "p_policy", "expired")
    }
}
