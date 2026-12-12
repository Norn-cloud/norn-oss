//! TIMER-ALARM-1: the cell's due work, run from the host's clock.
//!
//! A cell has deadlines nobody calls for: a quantity reservation's expiry, a
//! flow run's sleep or retry timer, and a decision's deadline
//! (DECISION-TERMINAL-1). The host learns the earliest of them
//! ([`next_due`](crate::timers::next_due)), wakes then (a Durable Object alarm, the dev host's loop),
//! and hands its clock to [`run_due`](crate::timers::run_due), which runs every item due by then
//! through the cell's ordinary checked commit paths.
//!
//! Every item is consumed by the commit that handles it: a quantity expiry
//! and a flow timer consume their timer incarnation, and an expired decision
//! records its resolution. A wake delivered twice (at-least-once alarms, a
//! restart in between) finds nothing due the second time and commits
//! nothing. Time comes only from the host's clock argument.
//!
//! An item that is due but cannot be handled stays due, with its retry
//! eligibility kept in the cell per item and incarnation (TIMER-RETRY-1):
//! every wake, re-arm and cold open respects its backoff, failed tries count
//! toward a wake's budget, and items are tried earliest deadline first
//! across all three kinds, so a stuck item never starves the rest. An
//! expiry whose resolving commit failed is resumed from its recorded result.
//! A flow timer runs under its run's pinned rule and environment
//! (TIMER-PIN-1).
//!
//! APPROVAL-RECOVERY-1: a wake never executes an approved step on its own. An action step whose
//! approved call already has its outcome (it committed, or its refusal is
//! recorded) while its run has not consumed it is due work: the wake
//! delivers that outcome to the run, and it stays due until the run
//! consumes it. An approved call
//! that did not commit is not due work: it stays visibly approved and not
//! executed until the requester's own retry runs it.

mod action;

/// Service subject used by the governed action path on a timer wake.
pub const TIMER_PRINCIPAL: &str = "service:norn.timer";

/// Dedicated role held exclusively by [`TIMER_PRINCIPAL`], never assignable
/// to external callers or listed in standard host grant tables.
pub const TIMER_ROLE: &str = "norn.timer";

/// Prefix reserved for internal Norn service subjects.
pub const RESERVED_SERVICE_PREFIX: &str = "service:norn.";

/// Whether `subject` names a reserved internal Norn service principal.
#[must_use]
pub fn is_reserved_principal(subject: &str) -> bool {
    subject == TIMER_PRINCIPAL || subject.starts_with(RESERVED_SERVICE_PREFIX)
}

pub(crate) const TIMER_KEY_PREFIX: &str = "norn.timer/";

use std::collections::BTreeSet;

use norn_cell::MAIN_WORLD;
use norn_cell::due_retry::{DueRetry, approval_item, decision_item, question_item, timer_item};
use norn_cell::engine::SqlEngine;
use norn_cell::read::PendingTimer;
use norn_ir::RuntimeObject;
use norn_kernel::{
    CellCommit, CellHost, DecisionTurn, DueTimer, EnvelopeLimits, FactEvent, FactKey, LogicalTime,
    TurnEnvelopeLimits, TurnEnvelopeMeter, World,
};

use crate::decisions::OpenDecision;
use crate::flow_driver::{AsStarter, RecordedStep};
use crate::flow_question::PendingQuestionStep;
use crate::host::{ActionCell, DevHost};
use crate::question_routes::QuestionRuntime;
use crate::refusal::Refusal;

/// Host-supplied starter-impersonation and question-runtime seam for
/// dispatching parked `norn.question@1` steps (and timer-woken runs) on the
/// durable timer/alarm wake path under the run's recorded starter.
pub struct StepWake<'a, E: SqlEngine> {
    /// Run one step under the run's recorded starter (`acting = true`).
    pub as_starter: AsStarter<'a>,
    /// The cell's question/disclosure runtime.
    pub disclosure: &'a dyn QuestionRuntime<E>,
}

/// The most items one [`run_due`] call tries, handled or failed alike; the
/// rest are left for the next wake, which [`DueWork::next`] then asks for at
/// once.
pub const MAX_DUE_STEPS: usize = 64;

/// The first backoff of an item that was due but could not be handled (a run
/// of a retired flow, a refused turn); it doubles with each failure of the
/// same incarnation, up to [`MAX_RETRY_MS`]. The retry eligibility is kept
/// in the cell (TIMER-RETRY-1), so every wake, request, cold open and the
/// dev host's loop respect it, and one stuck item never wakes the cell in a
/// tight loop.
pub const STUCK_RETRY_MS: u64 = 60_000;

/// The longest backoff of an item that keeps failing.
pub const MAX_RETRY_MS: u64 = 3_600_000;

/// What one [`run_due`] call did, and when the host should wake next.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DueWork {
    /// Quantity reservations released at their expiry.
    pub expired_reservations: u32,
    /// Flow timers delivered to their runs (or consumed, for a timer no run
    /// waits on any more).
    pub timers: u32,
    /// Decisions resolved as expired.
    pub decisions: u32,
    /// Approved action steps whose recorded outcome was delivered to their
    /// runs (APPROVAL-RECOVERY-1); no action was called.
    pub steps: u32,
    /// Why each item that was due could not be handled, for the operator's
    /// log; such an item stays due and is retried after its backoff.
    pub failed: Vec<String>,
    /// When to wake next (logical milliseconds), or `None` when nothing is
    /// pending: the wake time itself when eligible work was left for the
    /// next wake, else the earliest time any pending item may be tried (its
    /// deadline, or its retry eligibility after a failure).
    pub next: Option<u64>,
}

impl DueWork {
    /// Whether anything was committed.
    #[must_use]
    pub const fn committed(&self) -> bool {
        self.expired_reservations > 0 || self.timers > 0 || self.decisions > 0 || self.steps > 0
    }
}

enum FenceState {
    None,
    Pending,
    Durable,
}

fn fence_state<E: SqlEngine>(host: &DevHost<E>) -> FenceState {
    let Ok(guard) = host.cell.lock() else {
        return FenceState::None;
    };
    let Some(cell) = guard.as_ref() else {
        return FenceState::None;
    };
    let store = cell.owner();
    if matches!(store.scrub_status(), norn_cell::ScrubStatus::Fenced { .. }) {
        if store.fence_persist_pending() {
            FenceState::Pending
        } else {
            FenceState::Durable
        }
    } else {
        FenceState::None
    }
}

/// OPEN-CHECKPOINT-1: backoff (logical ms) before retrying
/// an alarm wake when durable fence persistence failed transiently.
pub const FENCE_RETRY_MS: u64 = 1_000;

/// OPEN-CHECKPOINT-1: whether the cell has been fenced
/// by its history scrub (locally or durably by a sibling).
#[must_use]
pub fn is_fenced<E: SqlEngine>(host: &DevHost<E>) -> bool {
    !matches!(fence_state(host), FenceState::None)
}

/// OPEN-CHECKPOINT-1: whether a local fence finding still
/// awaits durable persistence in `_norn_meta`, so alarm hosts must keep waking.
#[must_use]
pub fn is_fence_persist_pending<E: SqlEngine>(host: &DevHost<E>) -> bool {
    matches!(fence_state(host), FenceState::Pending)
}

fn fenced_due_work(finding: &str, next: Option<u64>) -> DueWork {
    let mut work = DueWork {
        next,
        ..DueWork::default()
    };
    work.failed
        .push(format!("history scrub: the cell is fenced: {finding}"));
    work
}

/// Retry durable fence persistence directly under the cell mutex without going
/// through `host.cell`'s fence refusal.
fn retry_pending_fence<E: SqlEngine>(host: &DevHost<E>, now: LogicalTime) -> Option<DueWork> {
    let guard = host.cell.lock().ok()?;
    let cell = guard.as_ref()?;
    let store = cell.owner();
    if !matches!(store.scrub_status(), norn_cell::ScrubStatus::Fenced { .. }) {
        return None;
    }
    let status = store.scrub_step();
    let finding = if let norn_cell::ScrubStatus::Fenced { finding } = status {
        finding
    } else {
        "the history scrub found a defect".to_owned()
    };
    let next = store
        .fence_persist_pending()
        .then(|| now.as_millis().saturating_add(FENCE_RETRY_MS));
    Some(fenced_due_work(&finding, next))
}

/// The earliest time the cell has work to try (logical milliseconds): a
/// timer (quantity or flow), an open decision's expiry, a recorded expiry
/// still to resolve, or an approved step's outcome still to deliver, each no
/// earlier than its retry eligibility when it
/// failed before (TIMER-RETRY-1). It may already have passed: the host then
/// wakes at once. `None` when nothing is pending.
///
/// # Errors
/// A host failure.
pub fn next_due<E: SqlEngine>(host: &DevHost<E>) -> Result<Option<u64>, Refusal> {
    match fence_state(host) {
        FenceState::Durable => return Ok(None),
        FenceState::Pending => return Ok(Some(0)),
        FenceState::None => {}
    }
    let _epoch = host.definition_read()?;
    let cell = match host.cell() {
        Ok(cell) => cell,
        Err(err) if err.code == crate::refusal::codes::CELL_FENCED => {
            return Ok(is_fence_persist_pending(host).then_some(0));
        }
        Err(err) => return Err(err),
    };
    if cell.owner().scrub_pending() {
        return Ok(Some(0));
    }
    next_wake(&cell)
}

/// OPEN-CHECKPOINT-1: how long after a wake that ran a scrub step
/// the next one is due (logical milliseconds), so requests interleave with
/// the scrub's steps.
pub const SCRUB_PAUSE_MS: u64 = 1;

/// One item due at a wake.
enum Item {
    Quantity(PendingTimer),
    Timer(PendingTimer),
    Decision(Box<OpenDecision>),
    Step(Box<RecordedStep>),
    Question(Box<PendingQuestionStep>),
}

impl Item {
    /// When it fell due, then its kind and id: the order items are tried in.
    fn order(&self) -> (u64, u8, &str) {
        match self {
            Self::Quantity(pending) => (pending.timer.due, 0, &pending.timer.timer_id),
            Self::Timer(pending) => (pending.timer.due, 1, &pending.timer.timer_id),
            Self::Decision(decision) => (decision.expires_at_ms, 2, &decision.id),
            Self::Step(step) => (step.approved_at_ms, 3, &step.decision_id),
            Self::Question(step) => (step.due_at_ms, 4, &step.command_id),
        }
    }

    /// Its retry key and incarnation (TIMER-RETRY-1).
    fn retry_key(&self) -> (String, u64) {
        match self {
            Self::Quantity(pending) | Self::Timer(pending) => {
                (timer_item(&pending.timer.timer_id), pending.commit_seq)
            }
            Self::Decision(decision) => (decision_item(&decision.id), decision.generation.0),
            Self::Step(step) => (approval_item(&step.decision_id), 1),
            Self::Question(step) => (question_item(&step.command_id), step.generation),
        }
    }
}

/// Run what is due at `now`, trying at most [`MAX_DUE_STEPS`] items:
/// release expired quantity reservations, deliver flow timers to their runs,
/// and resolve decisions past their deadline (resuming an expiry whose
/// resolving commit never landed). Items are tried earliest deadline first
/// across all kinds, each committing on its own through the cell's ordinary
/// path; one that cannot be handled is recorded with its retry eligibility
/// (TIMER-RETRY-1), counts toward the budget, and never stops the items behind
/// it. An item still within its backoff is not tried.
///
/// # Errors
/// A host failure reading the cell or recording a failure. An item that
/// fails is not an error of the call: it stays due.
pub fn run_due<E: SqlEngine>(host: &DevHost<E>, now: LogicalTime) -> Result<DueWork, Refusal> {
    run_due_with(host, now, None)
}

/// Like [`run_due`], also dispatching parked `norn.question@1` steps (both
/// already-parked steps and those parked by timers fired during this wake)
/// through `wake` under each run's recorded starter (`QUESTION-STEP-1`).
///
/// # Errors
/// A host failure reading the cell or recording a failure.
pub fn run_due_with<E: SqlEngine>(
    host: &DevHost<E>,
    now: LogicalTime,
    wake: Option<StepWake<'_, E>>,
) -> Result<DueWork, Refusal> {
    if let Some(work) = retry_pending_fence(host, now) {
        return Ok(work);
    }
    let mut work = DueWork::default();
    let mut pending_questions: Vec<PendingQuestionStep> = Vec::new();
    let mut woken_runs: BTreeSet<String> = BTreeSet::new();
    let Some((more, scrub_at, effective_now)) = run_due_in_cell(
        host,
        now,
        wake.is_some(),
        &mut work,
        &mut pending_questions,
        &mut woken_runs,
    )?
    else {
        return Ok(work);
    };

    let at = effective_now.as_millis();
    if let Some(wake) = wake {
        drive_wake_questions(
            host,
            &wake,
            pending_questions,
            &woken_runs,
            (effective_now, at),
            &mut work,
        )?;
    }

    let _epoch = host.definition_read()?;
    let cell = host.cell()?;
    work.next = continuation(&cell, at, more, scrub_at)?;
    Ok(work)
}

fn continuation<E: SqlEngine>(
    cell: &ActionCell<E>,
    at: u64,
    more: bool,
    scrub: Option<u64>,
) -> Result<Option<u64>, Refusal> {
    let pending = if more { None } else { next_wake(cell)? };
    Ok(norn_kernel::timer_schedule::wake_after_turn(
        at, more, pending, scrub,
    ))
}

fn run_due_in_cell<E: SqlEngine>(
    host: &DevHost<E>,
    now: LogicalTime,
    has_wake: bool,
    work: &mut DueWork,
    pending_questions: &mut Vec<PendingQuestionStep>,
    woken_runs: &mut BTreeSet<String>,
) -> Result<Option<(bool, Option<u64>, LogicalTime)>, Refusal> {
    let _epoch = host.definition_read()?;
    let mut cell = match host.cell() {
        Ok(cell) => cell,
        Err(err) if err.code == crate::refusal::codes::CELL_FENCED => {
            *work = retry_pending_fence(host, now)
                .unwrap_or_else(|| fenced_due_work(&err.message, None));
            return Ok(None);
        }
        Err(err) => return Err(err),
    };
    let scrub = cell.owner().scrub_step();
    if let norn_cell::ScrubStatus::Fenced { finding } = &scrub {
        let next = cell
            .owner()
            .fence_persist_pending()
            .then(|| now.as_millis().saturating_add(FENCE_RETRY_MS));
        *work = fenced_due_work(finding, next);
        return Ok(None);
    }
    let scrubbing = matches!(scrub, norn_cell::ScrubStatus::Verifying { .. });
    let now = crate::actions::turn_clock(&mut cell, now)?;
    let at = now.as_millis();
    let scrub_at = scrubbing.then(|| at.saturating_add(SCRUB_PAUSE_MS));
    cell.owner().prune_timer_retries().map_err(Refusal::host)?;
    let mut items = eligible(&cell, at, has_wake)?;
    let (take, more) = norn_kernel::timer_schedule::dispatch_window(items.len(), MAX_DUE_STEPS);
    items.truncate(take);
    let step_budget = u64::try_from(MAX_DUE_STEPS).unwrap_or(1);
    let mut meter = TurnEnvelopeMeter::with_limits(
        EnvelopeLimits::V1,
        TurnEnvelopeLimits {
            max_events: u64::from(EnvelopeLimits::V1.max_events).saturating_mul(step_budget),
            max_commands: u64::from(EnvelopeLimits::V1.max_commands).saturating_mul(step_budget),
            max_timers: u64::from(EnvelopeLimits::V1.max_timers).saturating_mul(step_budget),
        },
    );
    for item in items {
        let (key, incarnation) = item.retry_key();
        if let Item::Question(step) = item {
            pending_questions.push(*step);
            continue;
        }
        let handled = dispatch_due_item(host, &mut cell, &item, now, &mut meter, work, woken_runs);
        match handled {
            Ok(count) => {
                *count = count.saturating_add(1);
                cell.owner().clear_due_retry(&key).map_err(Refusal::host)?;
            }
            Err(why) => {
                cell.owner()
                    .record_due_failure(&key, incarnation, at, (STUCK_RETRY_MS, MAX_RETRY_MS))
                    .map_err(Refusal::host)?;
                work.failed.push(why);
            }
        }
    }
    if !has_wake {
        work.next = continuation(&cell, at, more, scrub_at)?;
        return Ok(None);
    }
    Ok(Some((more, scrub_at, now)))
}

fn dispatch_due_item<'w, E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    item: &Item,
    now: LogicalTime,
    meter: &mut TurnEnvelopeMeter,
    work: &'w mut DueWork,
    woken_runs: &mut BTreeSet<String>,
) -> Result<&'w mut u32, String> {
    match item {
        Item::Quantity(pending) => {
            cell.advance_to(now);
            cell.expire_quantity(pending)
                .map(|()| &mut work.expired_reservations)
                .map_err(|error| format!("quantity expiry {}: {error}", pending.timer.timer_id))
        }
        Item::Timer(pending) => norn_ir::runtime::decode(&pending.timer.timer)
            .map_err(Refusal::host)
            .and_then(|timer| {
                let due = DueTimer {
                    timer,
                    incarnation: norn_kernel::LedgerSeq(pending.commit_seq),
                };
                fire_timer(host, cell, &due, now, meter)
            })
            .map(|run_id| {
                if let Some(run_id) = run_id {
                    woken_runs.insert(run_id);
                }
                &mut work.timers
            })
            .map_err(|refusal| format!("timer {}: {}", pending.timer.timer_id, why(&refusal))),
        Item::Decision(decision) => expire_decision(cell, decision, now)
            .map(|()| &mut work.decisions)
            .map_err(|why| format!("decision {}: {why}", decision.id)),
        Item::Step(step) => crate::flow_driver::deliver_recorded(cell, step, now)
            .map(|()| &mut work.steps)
            .map_err(|refusal| format!("approved step {}: {}", step.decision_id, why(&refusal))),
        Item::Question(_) => unreachable!("question items are collected before dispatch"),
    }
}

/// Dispatch parked `norn.question@1` steps (already-parked or newly parked by
/// timers fired during this wake) under each run's recorded starter, without
/// holding `host.cell()` across `drive_run`. `as_requester` always returns
/// `None` so APPROVAL-RECOVERY-1 is preserved on alarm wakes.
fn drive_wake_questions<E: SqlEngine>(
    host: &DevHost<E>,
    wake: &StepWake<'_, E>,
    mut pending_questions: Vec<PendingQuestionStep>,
    woken_runs: &BTreeSet<String>,
    (now, at): (LogicalTime, u64),
    work: &mut DueWork,
) -> Result<(), Refusal> {
    if !woken_runs.is_empty() {
        let _epoch = host.definition_read()?;
        let cell = host.cell()?;
        for step in crate::flow_question::pending_question_steps(&cell)? {
            if woken_runs.contains(&step.run_id)
                && !pending_questions
                    .iter()
                    .any(|existing| existing.command_id == step.command_id)
            {
                pending_questions.push(step);
            }
        }
    }
    let no_requester: AsStarter<'_> = &|_, _| None;
    let mut driven_runs: BTreeSet<String> = BTreeSet::new();
    for step in pending_questions.into_iter().take(MAX_DUE_STEPS) {
        if !driven_runs.insert(step.run_id.clone()) {
            continue;
        }
        let key = question_item(&step.command_id);
        match crate::flow_driver::drive_run(
            host,
            &step.run_id,
            wake.as_starter,
            no_requester,
            wake.disclosure,
            now,
        ) {
            Ok(()) => {
                work.steps = work.steps.saturating_add(1);
                let cell = host.cell()?;
                cell.owner().clear_due_retry(&key).map_err(Refusal::host)?;
            }
            Err(refusal) => {
                let cell = host.cell()?;
                cell.owner()
                    .record_due_failure(&key, step.generation, at, (STUCK_RETRY_MS, MAX_RETRY_MS))
                    .map_err(Refusal::host)?;
                work.failed.push(format!(
                    "question step {}: {}",
                    step.command_id,
                    why(&refusal)
                ));
            }
        }
    }
    Ok(())
}

/// Every item due at `at` and eligible to be tried, earliest deadline first
/// across reservations, flow timers, decisions, approved steps, and parked
/// question steps, at most one more than the budget.
fn eligible<E: SqlEngine>(
    cell: &ActionCell<E>,
    at: u64,
    include_questions: bool,
) -> Result<Vec<Item>, Refusal> {
    let bound = MAX_DUE_STEPS.saturating_add(1);
    let reader = cell.owner().read();
    let mut items: Vec<Item> = reader
        .eligible_due_timers(at, bound, true)
        .map_err(Refusal::host)?
        .into_iter()
        .map(Item::Quantity)
        .collect();
    items.extend(
        reader
            .eligible_due_timers(at, bound, false)
            .map_err(Refusal::host)?
            .into_iter()
            .map(Item::Timer),
    );
    let retries = reader
        .due_retries(&decision_item(""))
        .map_err(Refusal::host)?;
    items.extend(
        decisions(cell)?
            .into_iter()
            .filter(|decision| {
                retry_at(
                    decision.expires_at_ms,
                    decision.generation.0,
                    retries.get(&decision_item(&decision.id)),
                ) <= at
            })
            .map(|decision| Item::Decision(Box::new(decision))),
    );
    let step_retries = reader
        .due_retries(&approval_item(""))
        .map_err(Refusal::host)?;
    items.extend(
        crate::flow_driver::recorded_steps(cell)?
            .into_iter()
            .filter(|step| {
                retry_at(
                    step.approved_at_ms,
                    1,
                    step_retries.get(&approval_item(&step.decision_id)),
                ) <= at
            })
            .map(|step| Item::Step(Box::new(step))),
    );
    if include_questions {
        let q_retries = reader
            .due_retries(&question_item(""))
            .map_err(Refusal::host)?;
        items.extend(
            crate::flow_question::pending_question_steps(cell)?
                .into_iter()
                .filter(|step| {
                    retry_at(
                        step.due_at_ms,
                        step.generation,
                        q_retries.get(&question_item(&step.command_id)),
                    ) <= at
                })
                .map(|step| Item::Question(Box::new(step))),
        );
    }
    items.sort_by(|left, right| left.order().cmp(&right.order()));
    items.truncate(bound);
    Ok(items)
}

/// Every decision a wake may resolve: the open ones, and the expiries
/// recorded whose resolving commit never landed.
fn decisions<E: SqlEngine>(cell: &ActionCell<E>) -> Result<Vec<OpenDecision>, Refusal> {
    let mut all = crate::decisions::open_decisions(cell.owner())?;
    all.extend(crate::decisions::stalled_expiries(cell.owner())?);
    Ok(all)
}

/// Resolve one overdue decision as expired; why it could not be.
fn expire_decision<E: SqlEngine>(
    cell: &mut ActionCell<E>,
    decision: &OpenDecision,
    now: LogicalTime,
) -> Result<(), String> {
    crate::decisions::expire(cell, decision, now).map_err(|refusal| why(&refusal).to_owned())?;
    let resolved = cell
        .owner()
        .read()
        .decision_resolution(MAIN_WORLD, &decision.id)
        .map_err(|error| error.to_string())?
        .is_some();
    if resolved {
        Ok(())
    } else {
        Err("its run's flow is retired".to_owned())
    }
}

/// Use the same eligibility for scheduling an alarm and selecting work on wake.
fn retry_at(due: u64, incarnation: u64, retry: Option<&DueRetry>) -> u64 {
    norn_kernel::timer_schedule::retry_deadline(
        due,
        incarnation,
        retry.map(|r| (r.incarnation, r.eligible_at)),
    )
}

/// When the cell next has work to try: the earliest timer or decision
/// deadline, or approved step outcome to deliver, each no earlier than its
/// retry eligibility (TIMER-RETRY-1).
fn next_wake<E: SqlEngine>(cell: &ActionCell<E>) -> Result<Option<u64>, Refusal> {
    let reader = cell.owner().read();
    let timer = reader.next_eligible_timer().map_err(Refusal::host)?;
    let retries = reader
        .due_retries(&decision_item(""))
        .map_err(Refusal::host)?;
    let decision = decisions(cell)?
        .into_iter()
        .map(|decision| {
            retry_at(
                decision.expires_at_ms,
                decision.generation.0,
                retries.get(&decision_item(&decision.id)),
            )
        })
        .min();
    let step_retries = reader
        .due_retries(&approval_item(""))
        .map_err(Refusal::host)?;
    let step = crate::flow_driver::recorded_steps(cell)?
        .into_iter()
        .map(|step| {
            retry_at(
                step.approved_at_ms,
                1,
                step_retries.get(&approval_item(&step.decision_id)),
            )
        })
        .min();
    let q_retries = reader
        .due_retries(&question_item(""))
        .map_err(Refusal::host)?;
    let question = crate::flow_question::pending_question_steps(cell)?
        .into_iter()
        .map(|step| {
            retry_at(
                step.due_at_ms,
                step.generation,
                q_retries.get(&question_item(&step.command_id)),
            )
        })
        .min();
    Ok([timer, decision, step, question]
        .into_iter()
        .fold(None, norn_kernel::timer_schedule::earliest))
}

/// What an item's refusal says for the operator: its host cause, else its code.
fn why(refusal: &Refusal) -> &str {
    refusal
        .extra
        .as_ref()
        .and_then(|extra| extra.cause.as_deref())
        .unwrap_or(&refusal.code)
}

/// Deliver one due timer: a flow run's timer goes to its run's timer turn
/// under the rule and environment the run was pinned to when it started
/// (TIMER-PIN-1), committed consuming the timer; a timer that names no live
/// run (the run ended, or nothing on this host scheduled it for a run) is
/// consumed by an empty commit, so its firing is on the ledger and it never
/// fires again. A run whose flow is retired, or whose pin is unavailable,
/// keeps waiting.
fn fire_timer<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    due: &DueTimer<RuntimeObject>,
    now: LogicalTime,
    meter: &mut TurnEnvelopeMeter,
) -> Result<Option<String>, Refusal> {
    let consumed = Some(due.consumed());
    let record = &due.timer.payload;
    if record.get("type").and_then(norn_ir::RuntimeValue::as_str) == Some(action::TYPE) {
        return action::deliver(host, cell, due, now, meter).map(|()| None);
    }
    let run_id = match (
        record.get("kind").and_then(norn_ir::RuntimeValue::as_str),
        record.get("runId").and_then(norn_ir::RuntimeValue::as_str),
    ) {
        (Some("timer"), Some(run_id)) => Some(run_id.to_owned()),
        _ => None,
    };
    let row = match &run_id {
        Some(run_id) => cell
            .owner()
            .read()
            .flow_run(MAIN_WORLD, run_id)
            .map_err(Refusal::host)?,
        None => None,
    };
    let (commit, woken_run) = match (run_id, row) {
        (Some(run_id), Some(row)) => {
            let flow = crate::run_routes::pinned_flow(cell.owner(), &row)?;
            let key = FactKey::new(flow.object_type.clone(), run_id.clone());
            let slice = norn_kernel::load_slice(&*cell, [key.clone()]).map_err(Refusal::host)?;
            match slice.get(&key).and_then(|state| state.values.clone()) {
                Some(run) => {
                    let output = norn_kernel::flow_turn::timer(
                        &flow.rule,
                        &flow.environment_hash,
                        run,
                        record.clone(),
                    )
                    .map_err(|error| Refusal::host(error.to_string()))?;
                    let model = cell.owner().model().clone();
                    let catalog = model
                        .type_catalog()
                        .with_governing_laws(model.law_artifacts());
                    let turn = DecisionTurn {
                        id: format!(
                            "norn.run/{run_id}/timer/{}/{}",
                            due.timer.id.0, due.incarnation.0
                        ),
                        now,
                        world: World::Main,
                        consumes: consumed,
                    };
                    let commit = norn_kernel::decision_cell_commit_with_host_and_meter(
                        &*cell, &catalog, &slice, &turn, &output, meter,
                    )
                    .map_err(|refusal| Refusal::host(refusal.code()))?;
                    (commit, Some(run_id))
                }
                None => (empty(consumed), None),
            }
        }
        _ => (empty(consumed), None),
    };
    CellHost::commit(cell, commit).map_err(|error| Refusal::from_commit_host_error(&error))?;
    Ok(woken_run)
}

fn empty(
    consumes: Option<norn_kernel::Consumed>,
) -> CellCommit<FactEvent, RuntimeObject, RuntimeObject> {
    CellCommit {
        consumes,
        ..CellCommit::empty()
    }
}
