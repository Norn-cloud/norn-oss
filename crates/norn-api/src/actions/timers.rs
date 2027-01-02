use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::timer_hold::{HoldPauses, TimerFailure, TimerHold, TimerOutlook};
use norn_ir::Keyed as _;
use norn_ir::v2::claims::{ActionContractV2, BindingMode, ResourceBinding};
use norn_ir::v2::timer::{
    ACTION_TIMER_PAYLOAD_TYPE, ActionTimerDeadline, ActionTimerSchedule, ActionTimerSpec,
};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactKind, PropertyId, RuntimeObject, RuntimeValue,
    SliceDeclaration, SliceKey, SliceReadPolicy,
};
use norn_kernel::action_commit::v2_exec::{V2_EXTENSION, V2Policy};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionReadAuthzRequest, ActionRefusal, CellHost, DecisionRefusal,
    DecisionTurn, DueTimer, FactKey, LedgerSeq, LogicalTime, RefusalCategory, Timer, World,
    commit_action, resolve_next_local_day_start_millis,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::authz::{AccessRequest, KernelAuthorizer, Operation};
use crate::fork_gate::PreviewExecution;
use crate::host::{ActionCell, DevHost, Reads};
use crate::kernel_set::retained_artifacts;
use crate::principal::TIMER_KEY_PREFIX;
use crate::refusal::Refusal;

pub const TIMER_PRINCIPAL: &str = "service:norn.timer";
pub const STUCK_RETRY_MS: u64 = 5_000;
pub const MAX_STUCK_RETRY_MS: u64 = 60_000;
pub(crate) const MAX_DUE_PER_TURN: usize = 64;

const HOLD_PAUSES: HoldPauses = HoldPauses {
    first_ms: STUCK_RETRY_MS,
    after_change_ms: MAX_STUCK_RETRY_MS,
    quiet_ms: 6 * 60 * 60 * 1_000,
};
const HELD_APART_MS: u64 = 1_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DueWork {
    pub timers: usize,
    pub failed: Vec<(String, Refusal)>,
    pub next: Option<u64>,
    pub notices: Vec<(String, TimerNotice)>,
    pub committed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerNotice {
    Delayed,
    Refused,
}

type Retained = Result<Arc<RetainedActions>, Refusal>;

enum Firing {
    Delivered,
    Refused,
    Held { first: bool, refusal: Refusal },
    PostsToLedger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Live,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub enum NotRun`"]
pub enum NotRun {
    #[doc = "`NotPermitted`"]
    NotPermitted,
    #[doc = "`PostsToLedger`"]
    PostsToLedger,
    #[doc = "`Refused`"]
    Refused,
}

pub(crate) struct Passed {
    pub(crate) action: String,
    pub(crate) due: u64,
    pub(crate) why: NotRun,
}

pub(crate) struct Moved {
    pub(crate) now: u64,
    pub(crate) done: bool,
    pub(crate) ran: usize,
    pub(crate) passed: Vec<Passed>,
    pub(crate) next: Option<u64>,
}

enum Unfired {
    NotPermitted,
    Unavailable(Box<Refusal>),
}

impl From<Refusal> for Unfired {
    fn from(refusal: Refusal) -> Self {
        Self::Unavailable(Box::new(refusal))
    }
}

#[derive(Deserialize)]
struct V2ActionExt {
    action: V2ActionDecl,
}

#[derive(Deserialize)]
struct V2ActionDecl {
    contract: ActionContractV2,
    #[serde(default)]
    slice: Vec<SliceDeclaration>,
    #[serde(default)]
    writes: Vec<V2Write>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    timers: Vec<ActionTimerSpec>,
}

#[derive(Deserialize)]
struct V2Write {
    binding: String,
    property: PropertyId,
}

pub(crate) struct RetainedActions {
    pub(super) version: u64,
    pub(super) receipt_sha256: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) model_hash: String,
    pub(super) actions: BTreeMap<String, RetainedAction>,
    pub(super) policy: V2Policy,
}

pub(super) struct RetainedAction {
    pub(super) artifact_id: String,
    pub(super) version: String,
    artifact: Box<RawValue>,
    root: OnceLock<Box<ActionRoot>>,
}

impl RetainedAction {
    fn admit(
        envelope: ArtifactEnvelope,
        artifact: Box<RawValue>,
    ) -> Result<(String, Self), Refusal> {
        let action_id = action_root(&envelope)?.action_id;
        let retained = Self {
            artifact_id: envelope.artifact_id,
            version: envelope.version,
            artifact,
            root: OnceLock::new(),
        };
        Ok((action_id, retained))
    }

    pub(super) fn root(&self) -> Result<&ActionRoot, Refusal> {
        if let Some(root) = self.root.get() {
            return Ok(root);
        }
        let envelope = retained_artifacts(&format!("[{}]", self.artifact.get()))
            .map_err(Refusal::host)?
            .pop()
            .ok_or_else(|| Refusal::host("the installed action is missing"))?;
        let root = Box::new(action_root(&envelope)?);
        Ok(self.root.get_or_init(|| root))
    }
}

fn action_root(envelope: &ArtifactEnvelope) -> Result<ActionRoot, Refusal> {
    envelope
        .payload
        .to_json_value()
        .decode()
        .map_err(Refusal::host)
}

struct InstancePin<'a> {
    binding: &'a str,
    object_type: &'a str,
    object_id: &'a str,
    property: &'a str,
    date: &'a str,
    timezone: &'a str,
    object_version: Option<u64>,
}

struct Delivery<'a> {
    source: &'a str,
    timer: &'a str,
    action: &'a str,
    ids: &'a RuntimeObject,
    instance_pin: Option<InstancePin<'a>>,
}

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

pub(crate) fn v2_contract(action: &ActionRoot) -> Option<ActionContractV2> {
    v2_declaration(action).map(|decl| decl.contract)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn written_properties(action: &ActionRoot) -> Vec<(String, String, String)> {
    let Some(V2ActionDecl {
        contract, writes, ..
    }) = v2_declaration(action)
    else {
        return Vec::new();
    };
    writes
        .into_iter()
        .filter_map(|write| {
            let bound = contract
                .bindings
                .iter()
                .find(|bound| bound.name == write.binding)?;
            Some((
                write.binding,
                bound.object_type.as_str().to_owned(),
                write.property.as_str().to_owned(),
            ))
        })
        .collect()
}

pub(crate) fn primary_binding(action: &ActionRoot) -> Option<ResourceBinding> {
    let bindings = v2_contract(action)?.bindings;
    BindingMode::PRIMARY_ORDER
        .into_iter()
        .find_map(|mode| bindings.iter().find(|binding| binding.mode == mode))
        .cloned()
}

pub(crate) fn posts_quantity(action: &ActionRoot) -> bool {
    action
        .extensions
        .as_ref()
        .and_then(|held| serde_json::to_value(held.get(V2_EXTENSION)?).ok())
        .and_then(|held| held.get("quantityEffects")?.as_array().cloned())
        .is_some_and(|effects| {
            effects
                .iter()
                .any(|effect| effect.get("template").is_some_and(|name| !name.is_null()))
        })
}

pub(super) struct Existing {
    pub(super) binding: String,
    pub(super) object_type: String,
    pub(super) link: Option<(String, String)>,
    pub(super) written: Vec<String>,
}

pub(super) fn existing_bindings(action: &ActionRoot) -> Vec<Existing> {
    let Some(decl) = v2_declaration(action) else {
        return Vec::new();
    };
    let (slice, writes) = (&decl.slice, &decl.writes);
    decl.contract
        .bindings
        .into_iter()
        .filter(|binding| binding.mode != BindingMode::Produce)
        .map(|binding| Existing {
            link: slice.iter().find_map(|entry| match &entry.key {
                SliceKey::Link { from, link } if entry.name == binding.name => {
                    Some((from.clone(), link.clone()))
                }
                SliceKey::Link { .. }
                | SliceKey::Parameter { .. }
                | SliceKey::TriggerObject
                | SliceKey::TriggerBefore
                | SliceKey::TriggerAfter
                | SliceKey::TriggerChanges
                | SliceKey::Property { .. }
                | SliceKey::Predicate { .. } => None,
            }),
            written: writes
                .iter()
                .filter(|write| write.binding == binding.name)
                .map(|write| write.property.as_str().to_owned())
                .collect(),
            object_type: binding.object_type.0,
            binding: binding.name,
        })
        .collect()
}

pub(crate) fn artifacts_declare_timers(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts
        .iter()
        .filter(|envelope| envelope.kind() == ArtifactKind::Action)
        .any(|envelope| {
            envelope
                .payload
                .to_json_value()
                .decode::<ActionRoot>()
                .ok()
                .and_then(|action| v2_declaration(&action))
                .is_some_and(|decl| !decl.timers.is_empty())
        })
}

fn v2_declaration(action: &ActionRoot) -> Option<V2ActionDecl> {
    let raw = action.extensions.as_ref()?.get(V2_EXTENSION)?;
    let value = serde_json::to_value(raw).ok()?;
    serde_json::from_value::<V2ActionExt>(value)
        .ok()
        .map(|ext| ext.action)
}

pub fn next_due<E: SqlEngine>(host: &DevHost<E>) -> Result<Option<u64>, Refusal> {
    outlook(host).map(|found| found.next)
}

pub(crate) fn outlook<E: SqlEngine>(host: &DevHost<E>) -> Result<TimerOutlook, Refusal> {
    let _epoch = host.definition_read()?;
    let cell = host.cell()?;
    cell.owner()
        .read()
        .next_eligible_action_timer(HELD_APART_MS)
        .map_err(Refusal::host)
}

#[cfg(not(target_arch = "wasm32"))]
fn with_retained<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<(crate::host::CellGuard<'_, E>, Retained), Refusal> {
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let cell = host.cell()?;
    let retained = super::v2::native::installed(&mut mount, &cell, None);
    Ok((cell, retained))
}

#[cfg(target_arch = "wasm32")]
fn with_retained<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<(crate::host::CellGuard<'_, E>, Retained), Refusal> {
    let cell = host.cell()?;
    let retained = load_retained_actions(&cell).map(Arc::new);
    Ok((cell, retained))
}

pub(crate) fn retained_actions<E: SqlEngine>(host: &DevHost<E>) -> Result<Retained, Refusal> {
    with_retained(host).map(|(_cell, retained)| retained)
}

pub(crate) struct OverdueRecords {
    pub(crate) action: String,
    pub(crate) records: Vec<(String, String)>,
    pub(crate) due: u64,
    pub(crate) held: bool,
}

pub(crate) fn any_overdue<E: SqlEngine>(host: &Reads<'_, E>, now: u64) -> Result<bool, Refusal> {
    host.with_store(|store| {
        let found = store.read().overdue_action_timers(now, 1);
        found.map(|found| !found.is_empty()).map_err(Refusal::host)
    })
}

pub(crate) fn overdue<E: SqlEngine>(
    host: &Reads<'_, E>,
    retained: Retained,
    now: u64,
    limit: usize,
) -> Result<(Vec<OverdueRecords>, bool), Refusal> {
    let mut found = host.with_store(|store| {
        store
            .read()
            .overdue_action_timers(now, limit.saturating_add(1))
            .map_err(Refusal::host)
    })?;
    if found.is_empty() {
        return Ok((Vec::new(), false));
    }
    let partial = found.len() > limit;
    found.truncate(limit);
    let retained = retained?;
    let records = found
        .into_iter()
        .filter_map(|found| {
            let action = found.timer.pointer("/payload/action")?.as_str()?;
            let ids = found.timer.pointer("/payload/ids")?;
            let target = retained.actions.get(action)?.root().ok()?;
            let records = timed_records(target, &v2_contract(target)?, |name| {
                ids.get(name).and_then(RuntimeValue::as_str)
            });
            Some(OverdueRecords {
                action: action.to_owned(),
                records,
                due: found.due,
                held: found.held,
            })
        })
        .collect();
    Ok((records, partial))
}

fn timed_records<'a>(
    action: &ActionRoot,
    contract: &ActionContractV2,
    id: impl Fn(&str) -> Option<&'a str>,
) -> Vec<(String, String)> {
    let linked = link_derived_bindings(action);
    contract
        .bindings
        .iter()
        .filter(|binding| binding.mode != BindingMode::Produce && !linked.contains(&binding.name))
        .filter_map(|binding| {
            Some((
                binding.object_type.as_str().to_owned(),
                id(&binding.name)?.to_owned(),
            ))
        })
        .collect()
}

pub fn run_due<E: SqlEngine>(
    host: &DevHost<E>,
    now: LogicalTime,
    budget: usize,
) -> Result<DueWork, Refusal> {
    let _epoch = host.definition_read()?;
    let (mut cell, retained) = with_retained(host)?;
    cell.advance_to(now);
    let effective = cell.now();
    let mut work = DueWork::default();
    let due_rows = cell
        .owner()
        .read()
        .eligible_due_action_timers(
            effective.as_millis(),
            budget.saturating_add(1),
            HELD_APART_MS,
        )
        .map_err(Refusal::host)?;
    let (take, more) = norn_kernel::timer_schedule::dispatch_window(due_rows.len(), budget);
    for pending in due_rows.into_iter().take(take) {
        fire(
            host,
            &mut cell,
            (&pending, &retained),
            (now, effective),
            &mut work,
        )?;
    }
    if take == 0 {
        cell.owner().match_action_timers().map_err(Refusal::host)?;
    }
    let pending = cell
        .owner()
        .read()
        .next_eligible_action_timer(HELD_APART_MS)
        .map_err(Refusal::host)?
        .next;
    work.next =
        norn_kernel::timer_schedule::wake_after_turn(effective.as_millis(), more, pending, None);
    Ok(work)
}

fn fire<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    (pending, retained): (&norn_cell::PendingTimer, &Retained),
    (now, effective): (LogicalTime, LogicalTime),
    work: &mut DueWork,
) -> Result<(), Refusal> {
    let timer_id = &pending.timer.timer_id;
    let action = || timed_action(pending).to_owned();
    let head = head(cell)?;
    let refusal = match decode_due_timer(pending)
        .and_then(|due| deliver(host, cell, (&due, retained), (effective, head), Turn::Live))
    {
        Ok(Firing::Delivered | Firing::Refused) => {
            work.timers = work.timers.saturating_add(1);
            work.committed = true;
            return Ok(());
        }
        Ok(Firing::PostsToLedger) => return Ok(()),
        Ok(Firing::Held { first, refusal }) => {
            if first {
                work.committed = true;
                work.notices.push((action(), TimerNotice::Refused));
            }
            work.failed.push((timer_id.clone(), refusal));
            return Ok(());
        }
        Err(refusal) => refusal,
    };
    let Some(retry) = cell
        .owner()
        .record_timer_failure(
            timer_id,
            pending.commit_seq,
            &TimerFailure {
                head,
                sample: now.as_millis(),
                now: effective.as_millis(),
                pauses: (STUCK_RETRY_MS, MAX_STUCK_RETRY_MS),
                fault: is_technical(&refusal),
            },
        )
        .map_err(Refusal::host)?
    else {
        return Ok(());
    };
    if retry.attempts == 1 {
        work.notices.push((action(), TimerNotice::Delayed));
    }
    work.failed.push((timer_id.clone(), refusal));
    Ok(())
}

fn timed_action(pending: &norn_cell::PendingTimer) -> &str {
    pending
        .timer
        .timer
        .pointer("/payload/action")
        .and_then(RuntimeValue::as_str)
        .unwrap_or("unknown")
}

pub(crate) fn standing<E: SqlEngine>(preview: &PreviewExecution<'_, E>) -> Result<Moved, Refusal> {
    let cell = preview.host().cell()?;
    let told = |error: &norn_cell::CellError| crate::fork_clock::told(error);
    let (now, done) = cell.owner().clock().map_err(|error| told(&error))?;
    let next = cell.owner().next_timer_after(now);
    Ok(Moved {
        now,
        done,
        ran: 0,
        passed: Vec::new(),
        next: next.map_err(|error| told(&error))?,
    })
}

pub(crate) fn run_until<E: SqlEngine>(
    preview: &PreviewExecution<'_, E>,
    to: u64,
) -> Result<Moved, Refusal> {
    let host = preview.host();
    let _epoch = host.definition_read()?;
    let (mut cell, retained) = with_retained(host)?;
    let told = |error: &norn_cell::CellError| crate::fork_clock::told(error);
    let from = cell.owner().aim_clock(to).map_err(|error| told(&error))?;
    cell.advance_to(LogicalTime::from_millis(from));
    let (mut ran, mut passed) = (0_usize, Vec::new());
    while let Some((pending, at)) = cell
        .owner()
        .next_untried_timer(to)
        .map_err(|error| told(&error))?
    {
        if ran.saturating_add(passed.len()) == MAX_DUE_PER_TURN {
            return Ok(Moved {
                now: cell.now().as_millis(),
                done: false,
                ran,
                passed,
                next: Some(pending.timer.due),
            });
        }
        cell.advance_to(LogicalTime::from_millis(at));
        let (now, head) = (cell.now(), head(&cell)?);
        let fired = decode_due_timer(&pending).and_then(|due| {
            preview.firing(timed_action(&pending), |host| {
                deliver(
                    host,
                    &mut cell,
                    (&due, &retained),
                    (now, head),
                    Turn::Preview,
                )
            })
        });
        let why = match fired {
            Ok(Firing::Delivered) => {
                ran = ran.saturating_add(1);
                continue;
            }
            Ok(Firing::Held { .. }) => NotRun::NotPermitted,
            Ok(Firing::PostsToLedger) => NotRun::PostsToLedger,
            Ok(Firing::Refused) | Err(_) => NotRun::Refused,
        };
        cell.owner()
            .pass_timer(&pending, at)
            .map_err(|error| told(&error))?;
        passed.push(Passed {
            action: timed_action(&pending).to_owned(),
            due: pending.timer.due,
            why,
        });
    }
    let now = cell.owner().reach_target().map_err(|error| told(&error))?;
    cell.advance_to(LogicalTime::from_millis(now));
    let next = cell
        .owner()
        .next_timer_after(now)
        .map_err(|error| told(&error))?;
    Ok(Moved {
        now,
        done: true,
        ran,
        passed,
        next,
    })
}

const fn is_technical(refusal: &Refusal) -> bool {
    refusal.status >= StatusCode::INTERNAL_SERVER_ERROR.as_u16()
}

fn head<E: SqlEngine>(cell: &ActionCell<E>) -> Result<u64, Refusal> {
    cell.owner().read().head_commit_seq().map_err(Refusal::host)
}

fn deliver<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    (due, retained): (&DueTimer<RuntimeObject>, &Retained),
    (now, head): (LogicalTime, u64),
    turn: Turn,
) -> Result<Firing, Refusal> {
    if now < due.timer.due {
        return Err(Refusal::host("action timer delivered before deadline"));
    }
    let delivery = Delivery::read(cell, due)?;
    let retained = retained.as_ref().map_err(Clone::clone)?;
    let mut outcome = None;
    host.authorizer.with_timer_principal(&mut || {
        outcome = Some(dispatch(
            host,
            cell,
            (&delivery, retained),
            due,
            (now, head),
            turn,
        ));
        Ok(())
    })?;
    outcome.ok_or_else(|| Refusal::host("the timer principal is unavailable"))?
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
            let object_version = match pin.get("objectVersion") {
                None => None,
                Some(RuntimeValue::Number(number)) if number.is_integer() => {
                    Some(number.to_string().parse::<u64>().map_err(|error| {
                        Refusal::host(format!("invalid action timer pin objectVersion: {error}"))
                    })?)
                }
                Some(
                    RuntimeValue::Null
                    | RuntimeValue::Bool(_)
                    | RuntimeValue::Number(_)
                    | RuntimeValue::String(_)
                    | RuntimeValue::Array(_)
                    | RuntimeValue::Object(_),
                ) => {
                    return Err(Refusal::host("invalid action timer pin objectVersion"));
                }
            };
            let parsed = InstancePin {
                binding: pin_field("binding")?,
                object_type: pin_field("objectType")?,
                object_id: pin_field("objectId")?,
                property: pin_field("property")?,
                date: pin_field("date")?,
                timezone: pin_field("timezone")?,
                object_version,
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

impl RetainedActions {
    fn check_installed<E: SqlEngine>(&self, cell: &ActionCell<E>) -> Result<(), Refusal> {
        let installed = cell
            .owner()
            .read()
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        if installed.is_none_or(|(version, receipt)| {
            version != self.version || receipt != self.receipt_sha256
        }) {
            return Err(Refusal::host("definitions changed during a timer turn"));
        }
        Ok(())
    }

    pub(super) fn check_authority<E: SqlEngine>(&self, host: &DevHost<E>) -> Result<(), Refusal> {
        if let Some(reason) = host.authorizer.authority_failure() {
            return Err(Refusal::host(format!("action authority failed: {reason}")));
        }
        let identity = host.authorizer.authority_identity();
        if !crate::privacy::read_binding::retained_authority_matches(
            self.version,
            &self.receipt_sha256,
            host.authorizer.requires_authority_identity(),
            host.authorizer.authority_version(),
            identity
                .as_ref()
                .map(|(version, receipt)| (*version, receipt.as_str())),
        ) {
            return Err(Refusal::host("action authority is stale"));
        }
        Ok(())
    }
}

pub(super) fn load_retained_actions<E: SqlEngine>(
    cell: &ActionCell<E>,
) -> Result<RetainedActions, Refusal> {
    let installed = cell
        .owner()
        .read()
        .installed_definitions(None)
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("no installed action definitions"))?;
    let artifacts = retained_artifacts(&installed.canonical_set).map_err(Refusal::host)?;
    let texts: Vec<Box<RawValue>> =
        serde_json::from_str(&installed.canonical_set).map_err(Refusal::host)?;
    let policy = V2Policy::from_artifacts(&artifacts).map_err(Refusal::host)?;
    let mut actions = BTreeMap::new();
    for (envelope, text) in artifacts.into_iter().zip(texts) {
        if envelope.kind() == ArtifactKind::Action {
            let (action_id, retained) = RetainedAction::admit(envelope, text)?;
            if actions.insert(action_id, retained).is_some() {
                return Err(Refusal::host("duplicate installed action id"));
            }
        }
    }
    Ok(RetainedActions {
        version: installed.version,
        receipt_sha256: installed.receipt_sha256,
        #[cfg(not(target_arch = "wasm32"))]
        model_hash: installed.model_hash,
        actions,
        policy,
    })
}

fn dispatch<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    (delivery, retained): (&Delivery<'_>, &RetainedActions),
    due: &DueTimer<RuntimeObject>,
    (now, head): (LogicalTime, u64),
    turn: Turn,
) -> Result<Firing, Refusal> {
    retained.check_installed(cell)?;
    retained.check_authority(host)?;
    let orphaned = |cell: &mut ActionCell<E>| {
        consume_orphaned_timer(cell, retained, delivery, due).map(|()| Firing::Refused)
    };
    let Some(source) = retained.actions.get(delivery.source) else {
        return orphaned(cell);
    };
    if verify_source_timer(source.root()?, delivery).is_err() {
        return orphaned(cell);
    }
    let Some(target) = retained.actions.get(delivery.action) else {
        return orphaned(cell);
    };
    let action = target.root()?;
    if turn == Turn::Preview && posts_quantity(action) {
        return Ok(Firing::PostsToLedger);
    }
    if review_mapped(action) {
        return consume_terminal_timer(cell, retained, delivery, due, "timer.review_target")
            .map(|()| Firing::Refused);
    }
    let Some(contract) = v2_contract(action) else {
        return orphaned(cell);
    };
    if verify_target_binding(&contract, delivery).is_err() {
        return orphaned(cell);
    }
    let permitted = host.authorizer.authorize(&AccessRequest {
        scope: host.scope(),
        actor: Some(TIMER_PRINCIPAL),
        operation: Operation::CallAction(delivery.action.to_owned()),
    });
    let fired = if permitted.is_err() {
        Err(Unfired::NotPermitted)
    } else {
        let kernel_call = build_timer_call(
            host,
            (target, action, &contract),
            (delivery, due),
            (now, cell.owner().world()),
        )?;
        commit_timer_delivery(
            host,
            cell,
            (delivery, due),
            retained,
            (action, &contract, &kernel_call),
        )
    };
    let unfired = match fired {
        Ok(fired) => return Ok(fired),
        Err(unfired) => unfired,
    };
    if bound_record_is_gone(cell, action, &contract, delivery)? {
        return consume_terminal_timer(cell, retained, delivery, due, "timer.instance_missing")
            .map(|()| Firing::Refused);
    }
    let first = match unfired {
        Unfired::Unavailable(refusal) => return Err(*refusal),
        Unfired::NotPermitted if turn == Turn::Preview => false,
        Unfired::NotPermitted => hold_timer(
            cell,
            retained,
            due,
            &TimerHold {
                action: delivery.action,
                code: crate::refusal::codes::AUTHZ_DENIED,
                head,
                now: now.as_millis(),
                pauses: HOLD_PAUSES,
            },
        )?,
    };
    Ok(Firing::Held {
        first,
        refusal: not_permitted(),
    })
}

fn hold_timer<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    retained: &RetainedActions,
    due: &DueTimer<RuntimeObject>,
    hold: &TimerHold<'_>,
) -> Result<bool, Refusal> {
    cell.with_definitions_version(retained.version, |cell| {
        cell.hold_timer(due, hold)
            .map_err(|error| Refusal::from_commit_host_error(&error))
    })
    .map_err(Refusal::host)?
}

fn consume_orphaned_timer<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    retained: &RetainedActions,
    delivery: &Delivery<'_>,
    due: &DueTimer<RuntimeObject>,
) -> Result<(), Refusal> {
    consume_terminal_timer(cell, retained, delivery, due, "timer.declaration_removed")
}

fn consume_terminal_timer<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    retained: &RetainedActions,
    delivery: &Delivery<'_>,
    due: &DueTimer<RuntimeObject>,
    code: &str,
) -> Result<(), Refusal> {
    cell.with_definitions_version(retained.version, |cell| {
        let head = head(cell)?;
        cell.commit_timer_refusal(due, head, delivery.action, code)
            .map(|_receipt| ())
            .map_err(|error| Refusal::from_commit_host_error(&error))
    })
    .map_err(Refusal::host)?
}

fn review_mapped(action: &ActionRoot) -> bool {
    action
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get(V2_EXTENSION))
        .and_then(|extension| serde_json::to_value(extension).ok())
        .and_then(|extension| extension.pointer("/action/review").cloned())
        .is_some_and(|review| !review.is_null())
}

fn link_derived_bindings(action: &ActionRoot) -> BTreeSet<String> {
    let Some(raw) = action
        .extensions
        .as_ref()
        .and_then(|ext| ext.get(V2_EXTENSION))
    else {
        return BTreeSet::new();
    };
    let Ok(value) = serde_json::to_value(raw) else {
        return BTreeSet::new();
    };
    value
        .pointer("/action/slice")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry.pointer("/key/link/from")?.as_str()?;
            entry.pointer("/key/link/link")?.as_str()?;
            entry.get("name")?.as_str().map(str::to_owned)
        })
        .collect()
}

fn build_timer_call<'a, E: SqlEngine>(
    host: &DevHost<E>,
    (retained, action, contract): (&'a RetainedAction, &'a ActionRoot, &ActionContractV2),
    (delivery, due): (&Delivery<'_>, &DueTimer<RuntimeObject>),
    (now, world): (LogicalTime, World),
) -> Result<ActionCall<'a>, Refusal> {
    let linked = link_derived_bindings(action);
    let bound_ids = contract
        .bindings
        .iter()
        .filter(|binding| !linked.contains(&binding.name))
        .filter_map(|binding| {
            delivery
                .ids
                .get(&binding.name)
                .map(|value| (binding.name.clone(), value.clone()))
        })
        .keyed();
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
        action_artifact_id: &retained.artifact_id,
        action_version: &retained.version,
        scope,
        actor: TIMER_PRINCIPAL.to_owned(),
        approved_intent: None,
        input,
        idempotency_key: key.clone(),
        object_type: None,
        turn: DecisionTurn {
            id: key,
            now,
            world,
            consumes: Some(due.consumed()),
        },
        trace: None,
        seen: norn_kernel::SeenRecords::NotGiven,
    })
}

fn verify_source_timer(source_action: &ActionRoot, delivery: &Delivery<'_>) -> Result<(), Refusal> {
    let (timer_spec, _source_tz) = v2_timer_spec(source_action, delivery.timer, delivery.action)
        .ok_or_else(|| Refusal::host("timer target is not declared by source action"))?;
    match (timer_spec.schedule(), &delivery.instance_pin) {
        (Ok(ActionTimerSchedule::After(_)), None) => Ok(()),
        (
            Ok(ActionTimerSchedule::At(ActionTimerDeadline::NextLocalDayStart {
                binding,
                property,
                ..
            })),
            Some(pin),
        ) => {
            if pin.binding != binding || pin.property != property.as_str() {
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
) -> Result<Firing, Unfired> {
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
        None,
    );
    cell.with_definitions_version(retained.version, |cell| {
        let head = head(cell)?;
        if let Some(pin) = &delivery.instance_pin
            && let Some(code) = check_instance_pin(
                cell,
                (action, contract, kernel_call),
                &authority,
                (delivery, due, pin),
            )
            .map_err(pin_unfired)?
        {
            return cell
                .commit_timer_refusal(due, head, delivery.action, code)
                .map(|_receipt| Firing::Refused)
                .map_err(|error| Refusal::from_commit_host_error(&error).into());
        }
        match commit_action(cell, &catalog, kernel_call, &authority) {
            Ok(ActionOutcome::Committed { .. }) => Ok(Firing::Delivered),
            Ok(ActionOutcome::Replayed { .. }) => {
                Err(Refusal::host("timer call key already committed").into())
            }
            Err(ActionRefusal::V2Domain {
                category: RefusalCategory::Precondition | RefusalCategory::Conflict,
                refusal,
            }) if is_terminal_timer_refusal(&refusal) => cell
                .commit_timer_refusal(due, head, delivery.action, &refusal.code)
                .map(|_receipt| Firing::Refused)
                .map_err(|error| Refusal::from_commit_host_error(&error).into()),
            Err(ActionRefusal::Decision(
                refusal @ (DecisionRefusal::ImmutableObject { .. }
                | DecisionRefusal::ImmutableStateWrite { .. }
                | DecisionRefusal::CreateOnlyField { .. }),
            )) => cell
                .commit_timer_refusal(due, head, delivery.action, refusal.code())
                .map(|_receipt| Firing::Refused)
                .map_err(|error| Refusal::from_commit_host_error(&error).into()),
            Err(error) => Err(unfired(error)),
        }
    })
    .map_err(Refusal::host)?
}

fn not_permitted() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        crate::refusal::codes::AUTHZ_DENIED,
        "the action timer is not authorized",
        "the installed rules, roles or records do not permit this timed action",
    )
}

fn pin_unfired(refusal: Refusal) -> Unfired {
    if matches!(
        refusal.code.as_str(),
        crate::refusal::codes::AUTHZ_DENIED | crate::refusal::codes::OBJECT_NOT_FOUND
    ) {
        Unfired::NotPermitted
    } else {
        refusal.into()
    }
}

fn unfired(error: ActionRefusal<norn_cell::CellError>) -> Unfired {
    match error {
        ActionRefusal::PermissionDenied { .. }
        | ActionRefusal::TargetNotFound
        | ActionRefusal::V2Domain {
            category: RefusalCategory::Permission | RefusalCategory::Visibility,
            ..
        } => Unfired::NotPermitted,
        ActionRefusal::MissingScope { .. }
        | ActionRefusal::UnsupportedEffect { .. }
        | ActionRefusal::InvalidInput { .. }
        | ActionRefusal::SliceObjectMissing { .. }
        | ActionRefusal::StalePreconditionRead { .. }
        | ActionRefusal::SeenChanged { .. }
        | ActionRefusal::ApprovedIntentChanged
        | ActionRefusal::IdempotencyConflict { .. }
        | ActionRefusal::ReceiptRefused { .. }
        | ActionRefusal::V2Refused { .. }
        | ActionRefusal::V2Domain { .. }
        | ActionRefusal::Decision(_) => action_refusal_to_host(error).into(),
    }
}

fn bound_record_is_gone<E: SqlEngine>(
    cell: &ActionCell<E>,
    action: &ActionRoot,
    contract: &ActionContractV2,
    delivery: &Delivery<'_>,
) -> Result<bool, Refusal> {
    let ids = |name: &str| delivery.ids.get(name).and_then(RuntimeValue::as_str);
    for (object_type, id) in timed_records(action, contract, ids) {
        let key = FactKey::new(object_type, id);
        if !cell.load(&key).map_err(Refusal::host)?.exists() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_instance_pin<E: SqlEngine>(
    cell: &ActionCell<E>,
    (action, contract, kernel_call): (&ActionRoot, &ActionContractV2, &ActionCall<'_>),
    authority: &KernelAuthorizer<'_>,
    (delivery, due, pin): (&Delivery<'_>, &DueTimer<RuntimeObject>, &InstancePin<'_>),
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
    if pin
        .object_version
        .is_some_and(|pinned| state.version.0 < pinned)
    {
        return Ok(Some("timer.deadline_superseded"));
    }
    let version_advanced = pin
        .object_version
        .is_some_and(|pinned| state.version.0 > pinned);
    if cell
        .owner()
        .read()
        .is_action_deadline_superseded(
            due.incarnation.0,
            (pin.object_type, pin.object_id, pin.property),
            delivery.action,
            version_advanced,
        )
        .map_err(Refusal::host)?
    {
        return Ok(Some("timer.deadline_superseded"));
    }
    Ok(None)
}

#[must_use]
fn is_terminal_timer_refusal(refusal: &norn_kernel::Refusal) -> bool {
    if matches!(
        refusal.code.as_str(),
        "claim.already_consumed"
            | "claim.missing"
            | "lifecycle.transition"
            | norn_kernel::refusal::IMMUTABLE_OBJECT
            | norn_kernel::refusal::CREATE_ONLY_FIELD
            | norn_ir::lifecycle_codes::IMMUTABLE_STATE_WRITE
            | "commit.refused"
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
        | ActionRefusal::SeenChanged { .. }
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
        ActionReadTypeAuthzRequest, CellCommit, CellHost, Consumed, DecisionTurn, Effect,
        LogicalTime, Timer, TimerId, World, commit_action,
    };
    use serde_json::{Value, json};

    use super::{
        MAX_DUE_PER_TURN, STUCK_RETRY_MS, TIMER_PRINCIPAL, action_refusal_to_host,
        load_retained_actions, next_due, run_due,
    };
    use crate::action_cell::{admitted_install, admitted_store_on};
    use crate::authz::{AccessRequest, Authorizer, KernelAuthorizer, read_denied};
    use crate::host::DevHost;
    use crate::kernel_set::prepare_action_model_for;
    use crate::policy::{LocalActor, PolicyEngine, with_actor};
    use crate::refusal::Refusal;
    use crate::runtime::{CellRuntime, LocalCellPacks};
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
        let artifact = retained
            .actions
            .get(action_id)
            .ok_or_else(|| Refusal::host("action not installed"))?;
        let action = artifact.root()?;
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
            seen: norn_kernel::SeenRecords::NotGiven,
        };
        let model = cell.owner().model().clone();
        let catalog = model.action_catalog();
        let authority = KernelAuthorizer(
            host.authorizer.as_ref(),
            host.scope(),
            Some(&retained.policy),
            None,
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

        drop(host);
        let reopened = HostStore::open(&db_path, model, StoreOptions::default())?;
        let host = test_host(reopened, Floor)?;
        assert_eq!(next_due(&host).map_err(refused)?, Some(expected_due));

        let just_before = expected_due.checked_sub(1).ok_or("underflow")?;
        let early = run_due(
            &host,
            LogicalTime::from_millis(just_before),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert_eq!((early.timers, early.next), (0, Some(expected_due)));
        assert_pass_status(&host, "p1", "active")?;

        let work = run_due(
            &host,
            LogicalTime::from_millis(expected_due),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert!(
            work.failed.is_empty(),
            "{timezone}/{valid_through}: {:?}",
            work.failed
        );
        assert_eq!((work.timers, work.next), (1, None));
        assert_eq!(
            run_due(
                &host,
                LogicalTime::from_millis(expected_due),
                MAX_DUE_PER_TURN
            )
            .map_err(refused)?
            .timers,
            0
        );
        assert_pass_status(&host, "p1", "expired")
    }

    #[test]
    fn day_boundary_issuance_replay_restart_and_expiry_across_timezones_and_dst() -> Checked {
        let cases = [
            ("America/New_York", "2026-06-15", 1_781_582_400_000_u64),
            ("America/Havana", "2026-03-07", 1_772_946_000_000_u64),
            ("America/Sao_Paulo", "2018-11-03", 1_541_300_400_000_u64),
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

        let day1_due = 1_781_582_400_000_u64;
        let day2_due = 1_781_668_800_000_u64;
        let t0 = day1_due.checked_sub(7_200_000).ok_or("underflow")?;
        setup_stale_day_passes(&host, t0, day1_due)?;

        let before_day1 = host.verified_head().map_err(refused)?;
        let work1 = run_due(&host, LogicalTime::from_millis(day1_due), MAX_DUE_PER_TURN)
            .map_err(refused)?;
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
        let work2 = run_due(&host, LogicalTime::from_millis(day2_due), MAX_DUE_PER_TURN)
            .map_err(refused)?;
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

        let due = 1_781_582_400_000_u64;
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

        let denied =
            run_due(&host, LogicalTime::from_millis(due), MAX_DUE_PER_TURN).map_err(refused)?;
        assert_eq!(
            (denied.timers, denied.failed.len(), denied.next),
            (
                0,
                1,
                Some(due.checked_add(STUCK_RETRY_MS).ok_or("overflow")?)
            )
        );
        assert_pass_status(&host, "p_policy", "active")?;

        deny_timer.store(false, Ordering::Release);
        let retried = run_due(
            &host,
            LogicalTime::from_millis(due.checked_add(STUCK_RETRY_MS).ok_or("overflow")?),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert!(retried.failed.is_empty(), "{:?}", retried.failed);
        assert_eq!((retried.timers, retried.next), (1, None));
        assert_pass_status(&host, "p_policy", "expired")
    }

    fn open_day_pass_store(
        db_path: &std::path::Path,
        documents: &[Value],
    ) -> Result<HostStore<NativeEngine>, Box<dyn std::error::Error>> {
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.to_vec().into())?;
        let engine = NativeEngine::open(db_path, StoreOptions::default())?;
        Ok(admitted_store_on(engine, documents, |model| {
            prepare_action_model_for(model, &artifacts)
        }))
    }

    fn install_day_pass_revision<E: SqlEngine>(
        host: &DevHost<E>,
        documents: &[Value],
        expected_version: u64,
        installed_at: u64,
    ) -> Checked {
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.to_vec().into())?;
        let (model, input) = admitted_install(
            documents,
            |m| prepare_action_model_for(m, &artifacts),
            installed_at,
        );
        let _installed = host
            .install_definitions(model, input, Some(expected_version))
            .map_err(refused)?;
        Ok(())
    }

    fn pass_issuer() -> LocalActor {
        LocalActor::new("clerk", vec!["member".to_owned(), "clerk".to_owned()])
    }

    #[test]
    fn native_cell_runtime_executes_due_action_timers_and_reports_next_wake() -> Checked {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("native-runtime.sqlite");
        let documents = day_pass_documents("America/New_York");
        let store = open_day_pass_store(&db_path, &documents)?;
        drop(store);

        let expected_due = 1_781_582_400_000_u64;
        let issued_at = expected_due.checked_sub(3_600_000).ok_or("underflow")?;
        let engine = NativeEngine::open(&db_path, StoreOptions::default())?;
        let runtime = CellRuntime::open_engine(
            engine,
            demo_scope(),
            issued_at,
            &LocalCellPacks::default(),
            None,
        )
        .map_err(refused)?;
        let issue = |caller: &LocalActor| {
            with_actor(Some(caller), || {
                invoke_input(
                    runtime.host(),
                    &caller.user_id,
                    "passes.issue",
                    "k-rt",
                    &json!({"pass": "p_rt"}),
                    &json!({"valid_through": "2026-06-15"}),
                    issued_at,
                )
            })
        };
        let member = LocalActor::new("clerk", vec!["member".to_owned()]);
        assert!(
            matches!(issue(&member), Err(error) if error.code == crate::refusal::codes::AUTHZ_DENIED)
        );
        assert_eq!(runtime.next_due_timer().map_err(refused)?, None);
        let issued = issue(&pass_issuer()).map_err(refused)?;
        assert!(matches!(issued, ActionOutcome::Committed { .. }));
        assert_eq!(
            runtime.next_due_timer().map_err(refused)?,
            Some(expected_due)
        );

        let _before = runtime.advance_clock_to(expected_due.checked_sub(1).ok_or("underflow")?);
        let early = runtime.run_due_timers().map_err(refused)?;
        assert_eq!((early.timers, early.next), (0, Some(expected_due)));
        assert_pass_status(runtime.host(), "p_rt", "active")?;

        let _at = runtime.advance_clock_to(expected_due);
        let work = runtime.run_due_timers().map_err(refused)?;
        assert!(work.failed.is_empty(), "{:?}", work.failed);
        assert_eq!((work.timers, work.next), (1, None));
        assert_pass_status(runtime.host(), "p_rt", "expired")
    }

    #[test]
    fn non_action_timers_before_batch_limit_do_not_starve_action_timer() -> Checked {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("starvation.sqlite");
        let documents = day_pass_documents("UTC");
        let store = open_day_pass_store(&db_path, &documents)?;
        let host = test_host(store, Floor)?;

        let expected_due = 1_781_568_000_000_u64;
        let issued_at = expected_due.checked_sub(3_600_000).ok_or("underflow")?;
        {
            let mut cell = host.cell().map_err(refused)?;
            cell.advance_to(LogicalTime::from_millis(issued_at));
            let mut effects = Vec::with_capacity(70);
            for idx in 0_u64..70 {
                let due = issued_at
                    .checked_add(idx)
                    .and_then(|v| v.checked_add(1))
                    .ok_or("overflow")?;
                effects.push(Effect::Schedule(Timer {
                    id: TimerId(format!("flow/non-action/{idx:03}")),
                    due: LogicalTime::from_millis(due),
                    payload: RuntimeObject::from([(
                        "type".to_owned(),
                        RuntimeValue::String("flow.wake/v1".to_owned()),
                    )]),
                }));
            }
            let _receipt = cell.commit(CellCommit {
                effects,
                ..CellCommit::empty()
            })?;
        }
        let _issued = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-starve",
            &json!({"pass": "p_starve"}),
            &json!({"valid_through": "2026-06-15"}),
            issued_at,
        )
        .map_err(refused)?;

        assert_eq!(next_due(&host).map_err(refused)?, Some(expected_due));
        let work = run_due(
            &host,
            LogicalTime::from_millis(expected_due),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert!(work.failed.is_empty(), "{:?}", work.failed);
        assert_eq!((work.timers, work.next), (1, None));
        assert_pass_status(&host, "p_starve", "expired")?;

        let remaining = host
            .cell()
            .map_err(refused)?
            .owner()
            .read()
            .pending_timers()?;
        assert_eq!(remaining.len(), 70, "non-action timers must remain pending");
        Ok(())
    }

    #[test]
    fn policy_engine_authorizes_permitted_timer_and_denies_forbidden_timer() -> Checked {
        let dir = tempfile::tempdir()?;
        let due = 1_781_568_000_000_u64;
        let issued_at = due.checked_sub(3_600_000).ok_or("underflow")?;
        let caller = pass_issuer();

        let allowed_docs = day_pass_documents("UTC");
        let allowed_store =
            open_day_pass_store(&dir.path().join("pe-allow.sqlite"), &allowed_docs)?;
        let allowed_policy = PolicyEngine::new();
        allowed_policy.refresh(&allowed_store).map_err(refused)?;
        let allowed_host = test_host(allowed_store, allowed_policy)?;
        let _issued = with_actor(Some(&caller), || {
            invoke_input(
                &allowed_host,
                "clerk",
                "passes.issue",
                "k-pe-allow",
                &json!({"pass": "p_allow"}),
                &json!({"valid_through": "2026-06-15"}),
                issued_at,
            )
        })
        .map_err(refused)?;
        let allowed_work = run_due(
            &allowed_host,
            LogicalTime::from_millis(due),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert!(allowed_work.failed.is_empty(), "{:?}", allowed_work.failed);
        assert_eq!((allowed_work.timers, allowed_work.next), (1, None));
        assert_pass_status(&allowed_host, "p_allow", "expired")?;

        let mut denied_docs = day_pass_documents("UTC");
        for doc in &mut denied_docs {
            if doc.get("artifactId").and_then(Value::as_str) == Some("passes.ops.policy")
                && let Some(roles) = doc.pointer_mut("/payload/rules/1/allOf/0/role/anyOf")
            {
                *roles = json!(["clerk"]);
            }
        }
        let denied_store = open_day_pass_store(&dir.path().join("pe-deny.sqlite"), &denied_docs)?;
        let denied_policy = PolicyEngine::new();
        denied_policy.refresh(&denied_store).map_err(refused)?;
        let denied_host = test_host(denied_store, denied_policy)?;
        let _issued = with_actor(Some(&caller), || {
            invoke_input(
                &denied_host,
                "clerk",
                "passes.issue",
                "k-pe-deny",
                &json!({"pass": "p_deny"}),
                &json!({"valid_through": "2026-06-15"}),
                issued_at,
            )
        })
        .map_err(refused)?;
        let denied_work = run_due(
            &denied_host,
            LogicalTime::from_millis(due),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert_eq!(
            (
                denied_work.timers,
                denied_work.failed.len(),
                denied_work.next
            ),
            (
                0,
                1,
                Some(due.checked_add(STUCK_RETRY_MS).ok_or("overflow")?)
            )
        );
        assert_pass_status(&denied_host, "p_deny", "active")
    }

    #[test]
    fn timezone_definition_change_after_issuance_still_delivers_issued_deadline() -> Checked {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("tz-change.sqlite");
        let store = open_day_pass_store(&db_path, &day_pass_documents("UTC"))?;
        let host = test_host(store, Floor)?;

        let utc_due = 1_781_568_000_000_u64;
        let issued_at = utc_due.checked_sub(3_600_000).ok_or("underflow")?;
        let _issued = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-tz",
            &json!({"pass": "p_tz"}),
            &json!({"valid_through": "2026-06-15"}),
            issued_at,
        )
        .map_err(refused)?;

        install_day_pass_revision(
            &host,
            &day_pass_documents("America/New_York"),
            1,
            issued_at.checked_add(1_000).ok_or("overflow")?,
        )?;

        let work =
            run_due(&host, LogicalTime::from_millis(utc_due), MAX_DUE_PER_TURN).map_err(refused)?;
        assert!(work.failed.is_empty(), "{:?}", work.failed);
        assert_eq!((work.timers, work.next), (1, None));
        assert_pass_status(&host, "p_tz", "expired")
    }

    #[test]
    fn same_date_renewal_in_different_timezone_supersedes_old_deadline() -> Checked {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("same-date-renew.sqlite");
        let store = open_day_pass_store(&db_path, &day_pass_documents("UTC"))?;
        let host = test_host(store, Floor)?;

        let utc_due = 1_781_568_000_000_u64;
        let ny_due = 1_781_582_400_000_u64;
        let issued_at = utc_due.checked_sub(3_600_000).ok_or("underflow")?;
        let _issued = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-issue",
            &json!({"pass": "p_same"}),
            &json!({"valid_through": "2026-06-15"}),
            issued_at,
        )
        .map_err(refused)?;

        install_day_pass_revision(
            &host,
            &day_pass_documents("America/New_York"),
            1,
            issued_at.checked_add(1_000).ok_or("overflow")?,
        )?;
        let _renewed = invoke_input(
            &host,
            "clerk",
            "passes.renew",
            "k-renew",
            &json!({"pass": "p_same"}),
            &json!({"valid_through": "2026-06-15"}),
            issued_at.checked_add(2_000).ok_or("overflow")?,
        )
        .map_err(refused)?;

        let before_utc = host.verified_head().map_err(refused)?;
        let work_utc =
            run_due(&host, LogicalTime::from_millis(utc_due), MAX_DUE_PER_TURN).map_err(refused)?;
        assert!(work_utc.failed.is_empty(), "{:?}", work_utc.failed);
        assert_eq!((work_utc.timers, work_utc.next), (1, Some(ny_due)));
        assert_pass_status(&host, "p_same", "active")?;

        let audit = host
            .cell()
            .map_err(refused)?
            .owner()
            .read()
            .ledger_page(before_utc.seq, 5)?;
        let refused_codes: Vec<&str> = audit
            .iter()
            .filter_map(|entry| entry.event.get("code").and_then(RuntimeValue::as_str))
            .collect();
        assert_eq!(refused_codes, vec!["timer.deadline_superseded"]);

        let work_ny =
            run_due(&host, LogicalTime::from_millis(ny_due), MAX_DUE_PER_TURN).map_err(refused)?;
        assert!(work_ny.failed.is_empty(), "{:?}", work_ny.failed);
        assert_eq!((work_ny.timers, work_ny.next), (1, None));
        assert_pass_status(&host, "p_same", "expired")
    }

    #[test]
    fn typed_commits_decode_cleanly_after_stale_timer_refusal() -> Checked {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("commits-after-refusal.sqlite");
        let store = open_day_pass_store(&db_path, &day_pass_documents("UTC"))?;
        let host = test_host(store, Floor)?;

        let due = 1_781_568_000_000_u64;
        let issued_at = due.checked_sub(3_600_000).ok_or("underflow")?;
        let _issued = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-issue",
            &json!({"pass": "p_hist"}),
            &json!({"valid_through": "2026-06-15"}),
            issued_at,
        )
        .map_err(refused)?;
        let _cancelled = invoke_input(
            &host,
            "clerk",
            "passes.cancel",
            "k-cancel",
            &json!({"pass": "p_hist"}),
            &json!({}),
            issued_at.checked_add(1_000).ok_or("overflow")?,
        )
        .map_err(refused)?;

        let work =
            run_due(&host, LogicalTime::from_millis(due), MAX_DUE_PER_TURN).map_err(refused)?;
        assert!(work.failed.is_empty(), "{:?}", work.failed);
        assert_eq!((work.timers, work.next), (1, None));

        let commits = host.cell().map_err(refused)?.commits()?;
        assert!(
            commits
                .iter()
                .any(|record| matches!(record.consumed, Some(Consumed::Timer { .. }))),
            "expected timer refusal commit record in typed history: {commits:?}"
        );
        Ok(())
    }

    #[test]
    fn clock_rollback_retry_floor_never_schedules_before_effective_now() -> Checked {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("clock-rollback-retry.sqlite");
        let store = open_day_pass_store(&db_path, &day_pass_documents("UTC"))?;
        let deny_timer = Arc::new(AtomicBool::new(true));
        let authz = ToggleTimerAuthz {
            deny_timer: Arc::clone(&deny_timer),
        };
        let host = test_host(store, authz)?;

        let due = 1_781_568_000_000_u64;
        let issued_at = due.checked_sub(3_600_000).ok_or("underflow")?;
        let effective = due.checked_add(10_000).ok_or("overflow")?;
        let rolled_back = due.checked_sub(60_000).ok_or("underflow")?;
        let expected_retry = effective.checked_add(STUCK_RETRY_MS).ok_or("overflow")?;
        let _issued = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-rollback",
            &json!({"pass": "p_rollback"}),
            &json!({"valid_through": "2026-06-15"}),
            issued_at,
        )
        .map_err(refused)?;
        host.cell()
            .map_err(refused)?
            .advance_to(LogicalTime::from_millis(effective));

        let failed = run_due(
            &host,
            LogicalTime::from_millis(rolled_back),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert_eq!(
            (failed.timers, failed.failed.len(), failed.next),
            (0, 1, Some(expected_retry))
        );
        let before_retry = run_due(&host, LogicalTime::from_millis(effective), MAX_DUE_PER_TURN)
            .map_err(refused)?;
        assert_eq!(
            (
                before_retry.timers,
                before_retry.failed.len(),
                before_retry.next
            ),
            (0, 0, Some(expected_retry))
        );

        deny_timer.store(false, Ordering::Release);
        let retried = run_due(
            &host,
            LogicalTime::from_millis(expected_retry),
            MAX_DUE_PER_TURN,
        )
        .map_err(refused)?;
        assert!(retried.failed.is_empty(), "{:?}", retried.failed);
        assert_eq!((retried.timers, retried.next), (1, None));
        assert_pass_status(&host, "p_rollback", "expired")
    }

    #[test]
    fn run_due_overflow_returns_immediate_continuation_at_effective_now() -> Checked {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("overflow-continuation.sqlite");
        let store = open_day_pass_store(&db_path, &day_pass_documents("UTC"))?;
        let host = test_host(store, Floor)?;

        let day1_due = 1_781_568_000_000_u64;
        let day2_due = 1_781_654_400_000_u64;
        let issued_at = day1_due.checked_sub(3_600_000).ok_or("underflow")?;
        let overflow_count = MAX_DUE_PER_TURN.checked_add(2).ok_or("overflow")?;
        for idx in 0..overflow_count {
            let pass_id = format!("p_{idx:03}");
            let key = format!("k-overflow-{idx:03}");
            let at = issued_at
                .checked_add(u64::try_from(idx)?)
                .ok_or("overflow")?;
            let _issued = invoke_input(
                &host,
                "clerk",
                "passes.issue",
                &key,
                &json!({"pass": pass_id}),
                &json!({"valid_through": "2026-06-15"}),
                at,
            )
            .map_err(refused)?;
        }
        let _later = invoke_input(
            &host,
            "clerk",
            "passes.issue",
            "k-overflow-later",
            &json!({"pass": "p_later"}),
            &json!({"valid_through": "2026-06-16"}),
            issued_at.checked_add(10_000).ok_or("overflow")?,
        )
        .map_err(refused)?;

        let effective = day1_due.checked_add(1_000).ok_or("overflow")?;
        let first = run_due(&host, LogicalTime::from_millis(effective), MAX_DUE_PER_TURN)
            .map_err(refused)?;
        assert!(first.failed.is_empty(), "{:?}", first.failed);
        assert_eq!(
            (first.timers, first.next),
            (MAX_DUE_PER_TURN, Some(effective))
        );

        let second = run_due(&host, LogicalTime::from_millis(effective), MAX_DUE_PER_TURN)
            .map_err(refused)?;
        assert!(second.failed.is_empty(), "{:?}", second.failed);
        assert_eq!((second.timers, second.next), (2, Some(day2_due)));

        for idx in 0..overflow_count {
            let pass_id = format!("p_{idx:03}");
            assert_pass_status(&host, &pass_id, "expired")?;
        }
        assert_pass_status(&host, "p_later", "active")
    }

    mod laws;
}
