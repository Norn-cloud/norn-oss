use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::time::{Duration, Instant};

use norn_kernel::{FactKey, FactMutation, FactWrite};
use norn_testkit::hegel::generators as gs;

use super::*;
use crate::actions::timers::{
    HELD_APART_MS, HOLD_PAUSES, TimerNotice, outlook, overdue, retained_actions, run_due,
};
use crate::runtime::HttpRequest;
use crate::timer_service::{
    CLOCK_JUMP_MS, SAFETY_CHECK_MS, SteadyClock, TimerHooks, refuse_timed_artifacts,
};

const FIRST_DUE: u64 = 1_781_568_000_000;
const DAY: u64 = 86_400_000;
const ISSUED: u64 = FIRST_DUE - 3_600_000;
const REFUSED: &str = "norn.action.timer.refused/v1";
const HELD: &str = "norn.action.timer.held/v1";

struct Gate {
    deny: Arc<AtomicBool>,
    down: Arc<AtomicBool>,
}

impl Authorizer for Gate {
    fn authority_failure(&self) -> Option<String> {
        self.down
            .load(Ordering::Acquire)
            .then(|| "unreadable".to_owned())
    }
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        Floor.authorize(request)
    }
    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if request.actor == TIMER_PRINCIPAL
            && self.deny.load(Ordering::Acquire)
            && request.target.key.starts_with('p')
        {
            return Err(ActionDenial::Forbidden {
                reason: "a detail that must not travel".to_owned(),
            });
        }
        Ok(())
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

struct Desk {
    _dir: tempfile::TempDir,
    path: PathBuf,
    model: norn_cell::Model,
    deny: Arc<AtomicBool>,
    down: Arc<AtomicBool>,
}

type Host = DevHost<NativeEngine>;
type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

impl Desk {
    fn new() -> Outcome<(Self, Host)> {
        Self::with(&day_pass_documents("UTC"))
    }

    fn with(documents: &[Value]) -> Outcome<(Self, Host)> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("desk.sqlite");
        let store = open_day_pass_store(&path, documents)?;
        let desk = Self {
            _dir: dir,
            path,
            model: store.model().clone(),
            deny: Arc::default(),
            down: Arc::default(),
        };
        drop(store);
        let host = desk.open()?;
        Ok((desk, host))
    }

    fn open(&self) -> Outcome<Host> {
        self.open_with(StoreOptions::default())
    }

    fn open_with(&self, options: StoreOptions) -> Outcome<Host> {
        test_host(
            HostStore::open(&self.path, self.model.clone(), options)?,
            Gate {
                deny: Arc::clone(&self.deny),
                down: Arc::clone(&self.down),
            },
        )
    }
}

fn issue(host: &Host, pass: &str, day: u64) -> Checked {
    let date = format!("2026-06-{}", day.saturating_add(15));
    let _outcome = invoke_input(
        host,
        "clerk",
        "passes.issue",
        &format!("k-{pass}"),
        &json!({"pass": pass}),
        &json!({"valid_through": date}),
        ISSUED,
    )
    .map_err(refused)?;
    Ok(())
}

fn touch(host: &Host, pass: &str, now: u64) -> Checked {
    let mut cell = host.cell().map_err(refused)?;
    cell.advance_to(LogicalTime::from_millis(now));
    let key = FactKey::new("passes.DayPass", pass);
    let state = cell.load(&key)?;
    let _receipt = cell.commit(CellCommit {
        writes: vec![FactWrite {
            key,
            expected: state.version,
            mutation: FactMutation::Put {
                values: state.values.ok_or("missing pass")?,
            },
        }],
        ..CellCommit::empty()
    })?;
    Ok(())
}

fn expired(host: &Host, pass: &str) -> Outcome<bool> {
    Ok(host
        .host_object("passes.DayPass", pass)
        .map_err(refused)?
        .ok_or("missing pass")?
        .get("status")
        .and_then(RuntimeValue::as_str)
        == Some("expired"))
}

fn count(seen: &mut BTreeMap<String, usize>, timer: String) {
    let times = seen.entry(timer).or_insert(0);
    *times = times.saturating_add(1);
}

fn receipts(host: &Host) -> Outcome<(BTreeMap<String, usize>, BTreeMap<String, usize>)> {
    let cell = host.cell().map_err(refused)?;
    let (mut refusals, mut firings) = (BTreeMap::new(), BTreeMap::new());
    for entry in cell.owner().read().ledger(0)? {
        if entry.event.get("type").and_then(RuntimeValue::as_str) == Some(HELD) {
            assert_eq!(
                entry.event.get("code").and_then(RuntimeValue::as_str),
                Some("authz.denied")
            );
            let timer = entry.event.get("timer").and_then(RuntimeValue::as_str);
            count(&mut refusals, timer.ok_or("no timer")?.to_owned());
        }
    }
    for record in cell.commits()? {
        if let Some(Consumed::Timer { id, .. }) = record.consumed {
            count(&mut firings, id.0);
        }
    }
    Ok((refusals, firings))
}

fn turn(host: &Host, now: u64) -> Outcome<super::super::DueWork> {
    let work = run_due(host, LogicalTime::from_millis(now), 1).map_err(refused)?;
    let effective = host.cell().map_err(refused)?.now().as_millis();
    if work.timers == 0 && work.failed.is_empty() {
        assert!(
            work.next.is_none_or(|next| next > effective),
            "nothing was tried and the next turn is already due"
        );
    }
    assert!(work.timers.saturating_add(work.failed.len()) <= 1);
    Ok(work)
}

fn settle(host: &Host, now: u64, bound: usize) -> Checked {
    for _ in 0..bound {
        if turn(host, now)?.next.is_none_or(|next| next > now) {
            return Ok(());
        }
    }
    Err("due timers kept the host busy".into())
}

#[hegel::test(crate::hegel_cases(40))]
fn a_due_action_runs_once_through_restarts_two_hosts_and_refusals(tc: hegel::TestCase) {
    let steps = tc.draw(gs::vecs(crate::ints(0_u8, 7)).min_size(4).max_size(24));
    let days = tc.draw(gs::vecs(crate::ints(0_u64, 1)).min_size(1).max_size(3));
    a_due_action_runs_once(&steps, &days).unwrap();
}

fn a_due_action_runs_once(steps: &[u8], days: &[u64]) -> Checked {
    let (desk, mut host) = Desk::new()?;
    let second = desk.open()?;
    let passes: Vec<(String, u64)> = days
        .iter()
        .enumerate()
        .map(|(index, day)| (format!("p{index}"), *day))
        .collect();
    for (pass, day) in &passes {
        issue(&host, pass, *day)?;
    }
    let mut now = ISSUED;
    for (index, step) in steps.iter().enumerate() {
        match step {
            0 => now = now.saturating_add(3_600_000),
            1 => now = now.saturating_add(DAY),
            2 => {
                drop(host);
                host = desk.open()?;
            }
            3 => {
                let _work = turn(&second, now)?;
            }
            4 => {
                let _was = desk.deny.fetch_xor(true, Ordering::AcqRel);
            }
            5 => touch(
                &host,
                &passes.iter().cycle().nth(index).ok_or("no pass")?.0,
                now,
            )?,
            6 => {
                let _work = turn(&host, now.saturating_sub(DAY))?;
            }
            _ => {
                let _work = turn(&host, now)?;
            }
        }
        let (refusals, firings) = receipts(&host)?;
        assert!(refusals.values().chain(firings.values()).all(|n| *n == 1));
        for (pass, day) in &passes {
            let due = FIRST_DUE.saturating_add(day.saturating_mul(DAY));
            assert!(!expired(&host, pass)? || now >= due);
        }
    }
    desk.deny.store(false, Ordering::Release);
    now = now.max(FIRST_DUE + DAY);
    for (pass, _) in &passes {
        touch(&host, pass, now)?;
    }
    now = now.saturating_add(HOLD_PAUSES.after_change_ms);
    let mut turns = passes.len().saturating_mul(2).saturating_add(1);
    while let Some(next) = turn(&host, now)?.next {
        now = now.max(next);
        turns = turns
            .checked_sub(1)
            .ok_or("due timers kept the host busy")?;
    }
    let (_, firings) = receipts(&host)?;
    assert_eq!(firings.len(), passes.len());
    for (pass, _) in &passes {
        assert!(expired(&host, pass)?);
    }
    assert_eq!(next_due(&host).map_err(refused)?, None);
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn an_action_without_permission_pauses_longer_never_stops_and_follows_a_change(
    tc: hegel::TestCase,
) {
    let late = tc.draw(crate::ints(0_u64, 10 * DAY));
    let changes = tc.draw(crate::ints(0_u64, 3));
    refusal_pauses(late, changes).unwrap();
}

fn refusal_pauses(late: u64, changes: u64) -> Checked {
    let (desk, mut host) = Desk::new()?;
    issue(&host, "p0", 0)?;
    desk.deny.store(true, Ordering::Release);
    let start = FIRST_DUE.saturating_add(late);
    let (mut now, mut tries, mut pause) = (start, 0_usize, 0);
    while now < start.saturating_add(DAY.saturating_mul(30)) {
        let work = turn(&host, now)?;
        assert_eq!((work.timers, work.failed.len()), (0, 1));
        let first = tries == 0;
        assert_eq!(work.committed, first);
        assert_eq!(
            work.notices
                .contains(&("passes.expire".to_owned(), TimerNotice::Refused)),
            first
        );
        tries = tries.saturating_add(1);
        let next = work.next.ok_or("the timer was given up")?;
        let step = next.checked_sub(now).ok_or("the next try is in the past")?;
        assert!(step >= pause && step > 0);
        assert!(step <= HOLD_PAUSES.quiet_ms);
        (pause, now) = (step, next);
    }
    assert_eq!(pause, HOLD_PAUSES.quiet_ms);
    host = {
        drop(host);
        desk.open()?
    };
    let _work = turn(&host, now)?;
    for _ in 0..changes {
        assert_eq!(turn(&host, now)?.failed.len(), 0);
        touch(&host, "p0", now)?;
        let next = next_due(&host).map_err(refused)?.ok_or("given up")?;
        assert!(next <= now.saturating_add(HOLD_PAUSES.after_change_ms));
        now = now.max(next);
        let work = turn(&host, now)?;
        assert_eq!((work.failed.len(), work.committed), (1, false));
    }
    let overdue = host
        .cell()
        .map_err(refused)?
        .owner()
        .read()
        .overdue_action_timers(now, usize::MAX)?;
    assert_eq!(
        overdue
            .iter()
            .map(|timer| (timer.due, timer.held))
            .collect::<Vec<_>>(),
        [(FIRST_DUE, true)]
    );
    assert_eq!(receipts(&host)?.0.values().sum::<usize>(), 1);
    desk.deny.store(false, Ordering::Release);
    touch(&host, "p0", now)?;
    settle(&host, now.saturating_add(HOLD_PAUSES.after_change_ms), 1)?;
    assert!(expired(&host, "p0")?);
    let cell = host.cell().map_err(refused)?;
    assert_eq!(
        cell.owner()
            .read()
            .overdue_action_timers(now, usize::MAX)?
            .len(),
        0
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(6))]
fn held_timers_try_one_at_a_time_and_share_the_host_with_allowed_ones(tc: hegel::TestCase) {
    let held = tc.draw(crate::ints(2_usize, 12));
    let tries = tc.draw(crate::ints(10_usize, 60));
    let quiet = tc.draw(crate::ints(0_u64, 3 * DAY));
    let failed_before = tc.draw(gs::booleans());
    let allowed = tc.draw(crate::ints(1_usize, 5));
    held_crowd((held, allowed), tries, (quiet, failed_before)).unwrap();
}

fn held_crowd(
    (held, allowed): (usize, usize),
    tries: usize,
    (quiet, failed_before): (u64, bool),
) -> Checked {
    let (desk, host) = Desk::new()?;
    for index in 0..held {
        issue(&host, &format!("p{index}"), 0)?;
    }
    for index in 0..allowed {
        issue(&host, &format!("free{index}"), 9)?;
    }
    desk.deny.store(true, Ordering::Release);
    let mut now = FIRST_DUE;
    for _ in 0..held {
        assert_eq!(turn(&host, now)?.failed.len(), 1);
    }
    for (limit, partial) in [(held, false), (held.saturating_sub(1), true)] {
        let (timers, more) = retained_actions(&host)
            .and_then(|retained| overdue(&host.reads(), retained, now, limit))
            .map_err(refused)?;
        assert_eq!((timers.len(), more), (limit, partial));
    }
    now = now.saturating_add(quiet);
    let mut last = None;
    for _ in 0..tries {
        touch(&host, "p0", now)?;
        now = now.max(next_due(&host).map_err(refused)?.ok_or("given up")?);
        let work = turn(&host, now)?;
        assert_eq!((work.failed.len(), work.committed), (1, false));
        if let Some(before) = last.replace(now) {
            assert!(now.saturating_sub(before) >= HELD_APART_MS);
        }
    }
    assert_eq!(receipts(&host)?.0.len(), held);
    now = now.max(FIRST_DUE + 9 * DAY).saturating_add(DAY);
    touch(&host, "p0", now)?;
    if failed_before {
        desk.down.store(true, Ordering::Release);
        for _ in 0..=allowed {
            assert_eq!(turn(&host, now)?.failed.len(), 1);
        }
        desk.down.store(false, Ordering::Release);
        now = now.saturating_add(DAY);
        touch(&host, "p0", now)?;
    }
    for index in 0..allowed {
        let shared = turn(&host, now)?;
        assert_eq!((shared.timers, shared.failed.len()), (0, 1));
        let work = turn(&host, now)?;
        assert_eq!((work.timers, work.failed.len()), (1, 0));
        let mut ran = 0_usize;
        for other in 0..allowed {
            ran = ran.saturating_add(usize::from(expired(&host, &format!("free{other}"))?));
        }
        assert_eq!(ran, index.saturating_add(1));
        now = now.saturating_add(DAY);
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(6))]
fn a_restored_store_verifies_and_keeps_one_receipt_and_one_firing(tc: hegel::TestCase) {
    let restores = tc.draw(crate::ints(1_usize, 3));
    let retry_between = tc.draw(gs::booleans());
    restored(restores, retry_between).unwrap();
}

fn restored(restores: usize, retry_between: bool) -> Checked {
    let (mut desk, mut host) = Desk::new()?;
    issue(&host, "p0", 0)?;
    desk.deny.store(true, Ordering::Release);
    let mut now = FIRST_DUE;
    let _work = turn(&host, now)?;
    let restore = |desk: &mut Desk, host: Host, name: String| -> Outcome<Host> {
        drop(host);
        let (target, staging) = (
            desk.path.with_file_name(&name),
            desk.path.with_file_name(format!("{name}-staging")),
        );
        let _report =
            crate::cell_restore::restore_cell(&desk.path, &target, &staging, None, false)?;
        let found = crate::cell_restore::diagnose_cell(&target)?;
        assert_eq!(
            found.pointer("/diagnosis/firstUnproven"),
            Some(&Value::Null)
        );
        desk.path = target;
        desk.open()
    };
    for index in 0..restores {
        host = restore(&mut desk, host, format!("r{index}"))?;
        if retry_between {
            now = now.saturating_add(DAY);
            assert_eq!(turn(&host, now)?.failed.len(), 1);
        }
        assert_eq!(receipts(&host)?.0.values().sum::<usize>(), 1);
    }
    desk.deny.store(false, Ordering::Release);
    now = now.saturating_add(DAY);
    settle(&host, now, 1)?;
    host = restore(&mut desk, host, "after".to_owned())?;
    assert!(expired(&host, "p0")?);
    assert_eq!(next_due(&host).map_err(refused)?, None);
    assert_eq!(turn(&host, now)?.timers, 0);
    let (refusals, firings) = receipts(&host)?;
    assert_eq!(
        (
            refusals.values().sum::<usize>(),
            firings.values().sum::<usize>()
        ),
        (1, 1)
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(8))]
fn a_timer_whose_record_is_gone_ends_with_one_receipt(tc: hegel::TestCase) {
    let denied = tc.draw(gs::booleans());
    let tried_before = tc.draw(gs::booleans());
    record_gone(denied, tried_before).unwrap();
}

fn record_gone(denied: bool, tried_before: bool) -> Checked {
    let (desk, host) = Desk::new()?;
    issue(&host, "p0", 0)?;
    let mut now = FIRST_DUE;
    if tried_before {
        desk.deny.store(true, Ordering::Release);
        assert_eq!(turn(&host, now)?.failed.len(), 1);
        now = now.saturating_add(DAY);
    }
    desk.deny.store(denied, Ordering::Release);
    {
        let mut cell = host.cell().map_err(refused)?;
        cell.advance_to(LogicalTime::from_millis(now));
        let key = FactKey::new("passes.DayPass", "p0");
        let expected = cell.load(&key)?.version;
        let _receipt = cell.commit(CellCommit {
            writes: vec![FactWrite {
                key,
                expected,
                mutation: FactMutation::Delete,
            }],
            ..CellCommit::empty()
        })?;
    }
    let work = turn(&host, now)?;
    assert_eq!((work.timers, work.failed.len(), work.next), (1, 0, None));
    assert_ended(&host, now, "timer.instance_missing")
}

fn assert_ended(host: &Host, now: u64, code: &str) -> Checked {
    let cell = host.cell().map_err(refused)?;
    let ended: Vec<_> = cell
        .owner()
        .read()
        .ledger(0)?
        .into_iter()
        .filter(|entry| entry.event.get("type").and_then(RuntimeValue::as_str) == Some(REFUSED))
        .filter_map(|entry| {
            entry
                .event
                .get("code")
                .and_then(RuntimeValue::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(ended, [code]);
    assert_eq!(
        cell.owner()
            .read()
            .overdue_action_timers(now, usize::MAX)?
            .len(),
        0
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(8))]
fn a_timer_on_a_record_that_may_not_change_ends_with_one_receipt(tc: hegel::TestCase) {
    let append_only = tc.draw(gs::booleans());
    let late = tc.draw(crate::ints(0_u64, 3));
    unchangeable(append_only, late).unwrap();
}

fn unchangeable(append_only: bool, late: u64) -> Checked {
    let mut documents = day_pass_documents("UTC");
    let pass = documents
        .iter_mut()
        .find(|doc| doc["artifactId"] == "passes.DayPass.entity")
        .and_then(|doc| doc.pointer_mut("/payload/objectType"))
        .ok_or("no pass type")?;
    let code = if append_only {
        pass["immutable"] = json!(true);
        "commit.immutable_object"
    } else {
        let code = pass.pointer_mut("/properties/0").ok_or("no code")?;
        code["immutableAfterCreate"] = json!(true);
        "commit.create_only_field"
    };
    let (_desk, host) = Desk::with(&documents)?;
    issue(&host, "p0", 0)?;
    let now = FIRST_DUE.saturating_add(late.saturating_mul(DAY));
    let work = turn(&host, now)?;
    assert_eq!((work.timers, work.failed.len(), work.next), (1, 0, None));
    assert!(!expired(&host, "p0")?);
    assert_eq!(turn(&host, now.saturating_add(DAY))?.timers, 0);
    assert_ended(&host, now, code)
}

#[hegel::test(crate::hegel_cases(40))]
fn only_a_missing_permission_is_held(tc: hegel::TestCase) {
    use norn_kernel::{ActionRefusal, DecisionRefusal, RefusalCategory};

    let category = [
        RefusalCategory::Permission,
        RefusalCategory::Visibility,
        RefusalCategory::Precondition,
        RefusalCategory::Conflict,
        RefusalCategory::Invalid,
        RefusalCategory::Limit,
        RefusalCategory::Internal,
    ]
    .into_iter()
    .nth(tc.draw(crate::ints(0_usize, 6)))
    .unwrap();
    let code = ["law.needs_approval", "law.evidence_missing", "stock.short"]
        .into_iter()
        .nth(tc.draw(crate::ints(0_usize, 2)))
        .unwrap();
    let held = |error| {
        matches!(
            super::super::unfired(error),
            super::super::Unfired::NotPermitted
        )
    };
    assert_eq!(
        held(ActionRefusal::V2Domain {
            category,
            refusal: Box::new(norn_kernel::Refusal::new(code, category, "waits")),
        }),
        matches!(
            category,
            RefusalCategory::Permission | RefusalCategory::Visibility
        )
    );
    let waits = super::super::action_refusal_to_host(ActionRefusal::V2Domain {
        category,
        refusal: Box::new(norn_kernel::Refusal::new(code, category, "waits")),
    });
    assert_eq!(
        super::super::is_technical(&waits),
        category == RefusalCategory::Internal
    );
    assert!(!held(ActionRefusal::Decision(DecisionRefusal::Host(
        norn_cell::CellError::UniqueConflict
    ))));
}

#[hegel::test(crate::hegel_cases(12))]
fn an_unreadable_authority_never_counts_as_a_refusal(tc: hegel::TestCase) {
    let tries = tc.draw(crate::ints(1_usize, 40));
    unreadable_authority(tries).unwrap();
}

fn unreadable_authority(tries: usize) -> Checked {
    let (desk, host) = Desk::new()?;
    issue(&host, "p0", 0)?;
    desk.down.store(true, Ordering::Release);
    desk.deny.store(true, Ordering::Release);
    let mut now = FIRST_DUE;
    for _ in 0..tries {
        let next = turn(&host, now)?.next.ok_or("the timer was given up")?;
        assert!(next > now && next <= now.saturating_add(super::super::MAX_STUCK_RETRY_MS));
        assert!(outlook(&host).map_err(refused)?.faulty);
        now = next;
    }
    assert!(receipts(&host)?.0.is_empty());
    desk.down.store(false, Ordering::Release);
    desk.deny.store(false, Ordering::Release);
    settle(&host, now, 1)?;
    assert!(expired(&host, "p0")?);
    assert!(!outlook(&host).map_err(refused)?.faulty);
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn a_due_action_too_large_to_save_waits_and_runs_once_it_fits(tc: hegel::TestCase) {
    let bytes = tc.draw(crate::ints(1_usize, 64));
    let tries = tc.draw(crate::ints(1_usize, 20));
    too_large_to_save(bytes, tries).unwrap();
}

fn too_large_to_save(bytes: usize, tries: usize) -> Checked {
    use super::super::{MAX_STUCK_RETRY_MS, STUCK_RETRY_MS};

    let (desk, host) = Desk::new()?;
    issue(&host, "p0", 0)?;
    drop(host);
    let host = desk.open_with(StoreOptions {
        payload_limit: norn_cell::PayloadLimit::at_most(bytes),
        ..StoreOptions::default()
    })?;
    let mut now = FIRST_DUE;
    for _ in 0..tries {
        let work = turn(&host, now)?;
        assert_eq!((work.timers, work.committed), (0, false));
        let codes: Vec<_> = work
            .failed
            .iter()
            .map(|(_, refusal)| (refusal.status, refusal.code.as_str()))
            .collect();
        assert_eq!(codes, [(422, "action.write.too_large")]);
        let next = work.next.ok_or("the timer was given up")?;
        let pause = next.checked_sub(now).ok_or("the next try is in the past")?;
        assert!((STUCK_RETRY_MS..=MAX_STUCK_RETRY_MS).contains(&pause));
        assert!(!outlook(&host).map_err(refused)?.faulty);
        assert!(!expired(&host, "p0")?);
        now = next;
    }
    drop(host);
    let host = desk.open()?;
    settle(&host, now, 1)?;
    assert!(expired(&host, "p0")?);
    assert_eq!(receipts(&host)?.1.values().sum::<usize>(), 1);
    Ok(())
}

fn audited_documents() -> Outcome<Vec<Value>> {
    let mut documents = day_pass_documents("UTC");
    let rules = documents
        .iter_mut()
        .find(|doc| doc["artifactId"] == "passes.ops.policy")
        .and_then(|doc| doc.pointer_mut("/payload/rules"))
        .and_then(Value::as_array_mut)
        .ok_or("no rules")?;
    rules.push(json!({
        "actions": ["norn.audit"],
        "allOf": [{"role": {"anyOf": ["records_auditor"]}}],
        "resourceType": "norn.Activity",
        "ruleId": "audit",
        "scope": {"dimensions": ["org", "environment"]}
    }));
    Ok(documents)
}

fn runtime(documents: &[Value]) -> Outcome<(tempfile::TempDir, CellRuntime<NativeEngine>)> {
    let dir = tempfile::tempdir()?;
    drop(open_day_pass_store(
        &dir.path().join("runtime.sqlite"),
        documents,
    )?);
    let runtime = runtime_on(&dir)?;
    Ok((dir, runtime))
}

fn runtime_on(dir: &tempfile::TempDir) -> Outcome<CellRuntime<NativeEngine>> {
    let path = dir.path().join("runtime.sqlite");
    CellRuntime::open_engine(
        NativeEngine::open(&path, StoreOptions::default())?,
        demo_scope(),
        ISSUED,
        &LocalCellPacks::default(),
        None,
    )
    .map_err(refused)
}

#[hegel::test(crate::hegel_cases(4))]
fn a_host_follows_rules_another_process_installed(tc: hegel::TestCase) {
    let runs = tc.draw(crate::ints(1_u64, 3));
    followed_rules(runs).unwrap();
}

fn followed_rules(runs: u64) -> Checked {
    let (dir, first) = runtime(&day_pass_documents("UTC"))?;
    for index in 0..runs {
        issue_as_clerk(&first, &format!("p{index}"))?;
    }
    let second = runtime_on(&dir)?;
    install_day_pass_revision(second.host(), &audited_documents()?, 1, ISSUED)?;
    let now = first.advance_clock_to(FIRST_DUE);
    for index in 0..runs {
        let work = first.run_timer_turn(now).map_err(refused)?;
        assert_eq!((work.timers, work.failed.len()), (1, 0));
        assert!(expired(first.host(), &format!("p{index}"))?);
    }
    assert_eq!(first.timers().status(), "ok");
    Ok(())
}

fn issue_as_clerk(runtime: &CellRuntime<NativeEngine>, pass: &str) -> Checked {
    with_actor(Some(&pass_issuer()), || issue(runtime.host(), pass, 0))
}

fn asked(
    runtime: &CellRuntime<NativeEngine>,
    path: &str,
    actor: Option<&LocalActor>,
) -> (u16, String) {
    let scope = demo_scope();
    let answer = runtime.dispatch(
        &HttpRequest {
            method: "GET".to_owned(),
            path: path.to_owned(),
            query: format!(
                "orgId={}&environmentId={}",
                scope.org_id, scope.environment_id
            ),
            headers: BTreeMap::new(),
            body: String::new(),
        },
        actor,
    );
    (answer.status, answer.body)
}

#[hegel::test(crate::hegel_cases(4))]
fn a_timer_list_keeps_no_read_waiting_behind_a_save(tc: hegel::TestCase) {
    let lists = tc.draw(crate::ints(4_usize, 8));
    lists_beside_a_save(lists).unwrap();
}

fn lists_beside_a_save(lists: usize) -> Checked {
    const LONGEST: Duration = Duration::from_secs(20);
    const TIMERS: &str = "/v1/cell/timers";
    const RECORD: &str = "/v1/objects/passes.DayPass/seen";
    let (_dir, runtime) = runtime(&audited_documents()?)?;
    let roles = ["clerk", "records_auditor"].map(str::to_owned);
    let auditor = LocalActor::new("casey", roles.to_vec());
    issue_as_clerk(&runtime, "seen")?;
    let ask = |path: &str| asked(&runtime, path, Some(&auditor));
    let during_a_save = |path: &'static str, waiting: usize| -> Outcome<_> {
        let host = runtime.host();
        let saving = host.cell().map_err(refused)?;
        let started = std::sync::Barrier::new(waiting.saturating_add(1));
        std::thread::scope(|scope| {
            let (tell, told) = std::sync::mpsc::channel();
            let (ask, started) = (&ask, &started);
            let lists: Vec<_> = (0..waiting)
                .map(|_| {
                    scope.spawn(move || {
                        started.wait();
                        ask(TIMERS)
                    })
                })
                .collect();
            started.wait();
            let since = Instant::now();
            let at_rest = || host.waiting.load(Ordering::Acquire) > 0 && host.reads_at_rest();
            let mut rested = waiting == 0;
            while !rested && since.elapsed() < LONGEST {
                std::thread::sleep(Duration::from_millis(5));
                rested = at_rest();
            }
            scope.spawn(move || tell.send(ask(path)));
            let answer = told.recv_timeout(LONGEST);
            drop(saving);
            assert!(rested, "a list waits for a save with a read connection");
            for list in lists {
                let late = list.join().ok();
                assert!(
                    late.as_ref()
                        .is_some_and(|late| late.0 == 200 && late.1.contains("passes.expire")),
                    "{late:?}"
                );
            }
            Ok(answer?)
        })
    };
    let quiet = during_a_save(TIMERS, 0)?;
    assert_eq!(quiet.0, 200, "{}", quiet.1);
    assert_eq!(quiet, ask(TIMERS));
    let record = ask(RECORD);
    assert_eq!(record.0, 200, "{}", record.1);
    let _now = runtime.advance_clock_to(FIRST_DUE + 1);
    assert_eq!(during_a_save(RECORD, lists)?, record);
    let late = ask(TIMERS);
    assert!(
        late.0 == 200 && late.1.contains("passes.expire"),
        "{late:?}"
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(16))]
fn only_an_auditor_learns_that_an_action_is_overdue(tc: hegel::TestCase) {
    let roles = tc.draw(gs::vecs(crate::ints(0_usize, 4)).max_size(5));
    let pending = tc.draw(crate::ints(0_u64, 3));
    overdue_visibility(&roles, pending).unwrap();
}

fn overdue_visibility(roles: &[usize], pending: u64) -> Checked {
    const ROLES: [&str; 5] = ["viewer", "member", "admin", "owner", "records_auditor"];
    let (_dir, runtime) = runtime(&audited_documents()?)?;
    let get = |path: &str, actor: Option<&LocalActor>| asked(&runtime, path, actor);
    let caller = LocalActor::new(
        "casey",
        roles
            .iter()
            .filter_map(|role| ROLES.get(*role))
            .map(|role| (*role).to_owned())
            .collect(),
    );
    let quiet = (get("/readyz", None), get("/v1/cell/timers", Some(&caller)));
    issue_as_clerk(&runtime, "seen")?;
    let scope = demo_scope();
    let reads = runtime
        .dispatch(
            &HttpRequest {
                method: "GET".to_owned(),
                path: "/v1/objects/passes.DayPass/seen".to_owned(),
                query: format!(
                    "orgId={}&environmentId={}",
                    scope.org_id, scope.environment_id
                ),
                headers: BTreeMap::new(),
                body: String::new(),
            },
            Some(&caller),
        )
        .status
        == 200;
    for index in 0..pending {
        issue_as_clerk(&runtime, &format!("p{index}"))?;
    }
    let _now = runtime.advance_clock_to(FIRST_DUE + 1);
    let late = (get("/readyz", None), get("/v1/cell/timers", Some(&caller)));
    assert_eq!(quiet.0, late.0);
    if roles.contains(&4) {
        let actions = serde_json::from_str::<Value>(&late.1.1)?
            .get("actions")
            .cloned();
        let want = if reads {
            json!([{"action": "passes.expire", "overdue": pending.saturating_add(1), "oldest": "hours", "refused": 0}])
        } else {
            json!([])
        };
        assert_eq!((late.1.0, actions), (200, Some(want)));
    } else {
        assert_eq!(late.1.0, 403);
        assert_eq!(quiet.1, late.1);
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(8))]
fn a_running_host_fires_on_time_and_sleeps_when_nothing_is_due(tc: hegel::TestCase) {
    let count = tc.draw(crate::ints(1_usize, 6));
    running_host(count).unwrap();
}

fn running_host(count: usize) -> Checked {
    let (_dir, runtime) = runtime(&day_pass_documents("UTC"))?;
    for index in 0..count {
        issue_as_clerk(&runtime, &format!("p{index}"))?;
    }
    let (wall, turns, commits) = (
        AtomicU64::new(ISSUED),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    );
    let until = |done: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !done() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5));
        }
        done()
    };
    std::thread::scope(|scope| -> Checked {
        let _running = runtime.timers().open();
        let _driver = scope.spawn(|| {
            runtime.drive_timers(&TimerHooks {
                wall: &|| {
                    let _turn = turns.fetch_add(1, Ordering::AcqRel);
                    Some(wall.load(Ordering::Acquire))
                },
                committed: &|| {
                    let _commit = commits.fetch_add(1, Ordering::AcqRel);
                },
                log: &|_| {},
            });
        });
        assert!(until(&|| turns.load(Ordering::Acquire) == 1));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(turns.load(Ordering::Acquire), 1);
        wall.store(FIRST_DUE, Ordering::Release);
        runtime.timers().ring();
        assert!(until(&|| commits.load(Ordering::Acquire) == count));
        for index in 0..count {
            assert!(expired(runtime.host(), &format!("p{index}"))?);
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(turns.load(Ordering::Acquire) <= count.saturating_add(3));
        assert!(runtime.timer_now().map_err(refused)? >= FIRST_DUE);
        assert_eq!(runtime.next_timer_wake().map_err(refused)?, None);
        Ok(())
    })?;
    assert_eq!(runtime.timers().status(), "ok");
    Ok(())
}

fn without_timers(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            let _timers = fields.remove("timers");
            fields.values_mut().for_each(without_timers);
        }
        Value::Array(items) => items.iter_mut().for_each(without_timers),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

#[hegel::test(crate::hegel_cases(4))]
fn a_host_without_a_running_clock_refuses_definitions_with_timers(tc: hegel::TestCase) {
    let declares = tc.draw(gs::booleans());
    still_host(declares).unwrap();
}

fn still_host(declares: bool) -> Checked {
    let timed = day_pass_documents("UTC");
    let mut plain = timed.clone();
    plain.iter_mut().for_each(without_timers);
    let (_dir, runtime) = runtime(if declares { &timed } else { &plain })?;
    assert_eq!(runtime.next_timer_wake().map_err(refused)?, None);
    let raw = (if declares { &timed } else { &plain })
        .iter()
        .map(serde_json::value::to_raw_value)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        refuse_timed_artifacts(raw.iter().map(|text| &**text)).is_err(),
        declares
    );
    assert_eq!(runtime.refuse_timers().is_err(), declares);
    if !declares {
        assert!(install_day_pass_revision(runtime.host(), &timed, 1, ISSUED).is_err());
        assert!(runtime.refuse_timers().is_ok());
    }
    assert_eq!(runtime.timers().status(), "off");
    Ok(())
}

#[hegel::test(crate::hegel_cases(4))]
fn a_commit_wakes_the_driver_only_when_a_timer_can_wait(tc: hegel::TestCase) {
    let declares = tc.draw(gs::booleans());
    commit_wakes(declares).unwrap();
}

fn commit_wakes(declares: bool) -> Checked {
    let mut documents = day_pass_documents("UTC");
    if !declares {
        documents.iter_mut().for_each(without_timers);
    }
    let (_dir, runtime) = runtime(&documents)?;
    let (turned, turns) = std::sync::mpsc::channel();
    let hang = Duration::from_secs(120);
    std::thread::scope(|scope| {
        let _running = runtime.timers().open();
        let _driver = scope.spawn(|| {
            runtime.drive_timers(&TimerHooks {
                wall: &|| {
                    let _heard = turned.send(());
                    Some(ISSUED)
                },
                committed: &|| {},
                log: &|_| {},
            });
        });
        turns.recv_timeout(hang)?;
        runtime.timers().ring();
        turns.recv_timeout(hang)?;
        let before = runtime.timers().heard();
        runtime.wake_timers();
        assert_eq!(runtime.timers().heard() != before, declares);
        Ok(())
    })
}

#[hegel::test(crate::hegel_cases(12))]
fn a_pending_timer_is_looked_at_within_the_hour(tc: hegel::TestCase) {
    let early = tc.draw(crate::ints(0_u64, 3_600_000));
    pending_wake(early).unwrap();
}

fn pending_wake(early: u64) -> Checked {
    let (_dir, runtime) = runtime(&day_pass_documents("UTC"))?;
    issue_as_clerk(&runtime, "p0")?;
    let now = runtime.advance_clock_to(FIRST_DUE.saturating_sub(early));
    assert_eq!(
        runtime.next_timer_wake().map_err(refused)?,
        Some(FIRST_DUE.min(now.saturating_add(SAFETY_CHECK_MS)))
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(3))]
fn one_wrong_clock_reading_far_ahead_is_not_believed(tc: hegel::TestCase) {
    let ahead = tc.draw(crate::ints(CLOCK_JUMP_MS + 5_000, 400 * DAY));
    let asked = AtomicUsize::new(0);
    let mut clock = SteadyClock::starting_at(ISSUED);
    let now = clock.sample(&|| {
        Some(if asked.fetch_add(1, Ordering::AcqRel) == 0 {
            ISSUED.saturating_add(ahead)
        } else {
            ISSUED
        })
    });
    assert!(now < ISSUED + CLOCK_JUMP_MS);
    assert_eq!(asked.load(Ordering::Acquire), 2);
}

#[hegel::test(crate::hegel_cases(8))]
fn background_work_measures_its_wait_for_the_store(tc: hegel::TestCase) {
    let held = Duration::from_millis(tc.draw(crate::ints(0, 80)));
    wait_for_the_store(held).unwrap();
}

fn wait_for_the_store(held: Duration) -> Checked {
    let (_dir, runtime) = runtime(&audited_documents()?)?;
    let host = runtime.host();
    let holder = host.cell().map_err(|refused| refused.message)?;
    let waited = std::thread::scope(|scope| {
        let waiter = scope.spawn(|| host.cell_after_requests().map(|(_cell, waited)| waited));
        while host.waiting.load(Ordering::Acquire) == 0 {
            std::thread::yield_now();
        }
        std::thread::sleep(held);
        drop(holder);
        waiter.join()
    })
    .map_err(|_panic| "the waiter stopped")?
    .map_err(|refused| refused.message)?;
    assert!(waited >= held, "{waited:?} {held:?}");
    Ok(())
}
