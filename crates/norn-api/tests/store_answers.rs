use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, CommitBatch, MAIN_WORLD, MarkingReveal, StoreOptions};
use norn_ir::RuntimeValue;
use serde_json::{Value, json};

use crate::carried_markings::{Failure, VAULT, filled, kept, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::outcome_choice::without_outcome;
use crate::query_support::governed::commit_owned;

const KEY: &str = "once";
const UNCONFIRMED: &str = "action.save_unconfirmed";
pub(crate) const STEPS: u32 = 4096;
const AMOUNTS: [i64; 2] = [3, 900];
const CALLS: &str = "\"o:norn.ActionCall\"";

fn vault(stored: &Path) -> Result<(), Failure> {
    let documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let rows = [("v1", 500_i64), ("v2", 497)].map(|(id, balance)| {
        put_row(
            VAULT,
            id,
            [("label", id.into()), ("balance", balance.into())],
        )
    });
    let ledger = put_row("treasury.Ledger", "l1", [("note", "ops".into())]);
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let batch = writes(
        demo_scope().key(),
        time,
        rows.into_iter().chain([ledger]).collect(),
    );
    filled(stored, &documents, &batch)
}

fn altered(stored: &Path, change: &str) -> Result<(), Failure> {
    let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
    Ok(engine.execute_batch(change)?)
}

type Told = (u16, Vec<(String, String)>, String);

fn dispatched<E: SqlEngine>(runtime: &CellRuntime<E>, role: &str, key: &str, amount: i64) -> Told {
    let mut body = json!({
        "ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": amount},
        "idempotencyKey": key
    });
    if role == "auditor"
        && let Some(fields) = body.as_object_mut()
    {
        let open = json!({"open": "Result of my own action"});
        fields.insert("outcome".to_owned(), open);
    }
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: "/v2/actions/treasury.disburse".to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
    let answer = runtime.dispatch(&request, Some(&actor));
    (answer.status, answer.headers, answer.body)
}

fn asked(stored: &Path, role: &str, amount: i64) -> Result<Told, Failure> {
    Ok(dispatched(&opened(stored, &[])?, role, KEY, amount))
}

fn code(told: &Told) -> Result<String, Failure> {
    let body: Value = serde_json::from_str(&told.2)?;
    let code = body.pointer("/refusal/code").and_then(Value::as_str);
    Ok(code.unwrap_or_default().to_owned())
}

#[test]
fn an_unconfirmed_save_asks_for_another_try_and_a_repeat_can_succeed() -> Result<(), Failure> {
    let fault = format!(
        "CREATE TRIGGER fault BEFORE INSERT ON {CALLS} BEGIN SELECT RAISE(ABORT, 'fault'); END;"
    );
    let mut answers = Vec::new();
    for amount in AMOUNTS {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("vault.sqlite");
        vault(&stored)?;
        altered(&stored, &fault)?;
        let before = kept(&stored)?.read().head_commit_seq()?;
        let told = asked(&stored, "operator", amount)?;
        assert_eq!(told.0, 503, "{amount}: {told:?}");
        assert_eq!(code(&told)?, UNCONFIRMED, "{amount}: {told:?}");
        let body: Value = serde_json::from_str(&told.2)?;
        assert_eq!(body.pointer("/refusal/retryable"), Some(&json!(true)));
        answers.push(told);
        let told = asked(&stored, "auditor", amount)?;
        assert_eq!(
            (told.0, code(&told)?.as_str()),
            (500, "decision.host"),
            "{amount}: {told:?}"
        );
        assert_eq!(kept(&stored)?.read().head_commit_seq()?, before, "{amount}");
        altered(&stored, "DROP TRIGGER fault;")?;
        let told = asked(&stored, "operator", amount)?;
        assert_eq!(told.0, 200, "{amount}: {told:?}");
    }
    let first = answers.first().ok_or("no answer")?;
    assert!(answers.iter().all(|answer| answer == first), "{answers:#?}");
    Ok(())
}

pub(crate) type Left = Rc<Cell<Option<u32>>>;

fn due(left: &Left) -> bool {
    let now = left.get();
    left.set(now.and_then(|left| left.checked_sub(1)));
    now == Some(0)
}

fn fault() -> CellError {
    CellError::Engine("injected fault".to_owned())
}

#[derive(Default, Clone)]
pub(crate) struct Faults {
    pub(crate) action_markings: Left,
    call: Left,
    commit: Left,
    change: Left,
    record: Rc<Cell<Record>>,
    busy: Rc<Cell<bool>>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Record {
    #[default]
    Read,
    Written,
}

fn renamed(record: Record) -> CommitBatch {
    let row = match record {
        Record::Read => put_row("treasury.Ledger", "l1", [("note", "new".into())]),
        Record::Written => put_row(
            VAULT,
            "v1",
            [("label", "new".into()), ("balance", 500_i64.into())],
        ),
    };
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    writes(demo_scope().key(), time, vec![row])
}

impl Faults {
    pub(crate) fn fail_at(&self, step: u32, busy: bool) {
        self.busy.set(busy);
        self.call.set(Some(step));
    }

    pub(crate) fn fail_save_at(&self, step: u32) {
        self.commit.set(Some(step));
    }

    pub(crate) fn failed(&self) -> bool {
        self.call.take().is_none() && self.commit.take().is_none()
    }
}

pub(crate) struct Faulty {
    inner: NativeEngine,
    stored: PathBuf,
    faults: Faults,
}

impl Faulty {
    fn step(&self) -> Result<(), CellError> {
        if due(&self.faults.call) {
            Err(if self.faults.busy.get() {
                CellError::StorageBusy
            } else {
                fault()
            })
        } else {
            Ok(())
        }
    }

    fn change(&self) -> Result<(), CellError> {
        if due(&self.faults.change) {
            let store = kept(&self.stored).map_err(|error| CellError::Engine(error.to_string()))?;
            drop(commit_owned(store, &renamed(self.faults.record.get()))?);
        }
        Ok(())
    }
}

impl SqlEngine for Faulty {
    forward_engine_metadata!();
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.step()?;
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.step()?;
        let marks = sql.contains("_norn_marking_snapshot")
            && params.contains(&SqlValue::Text(norn_kernel::ACTION_CALL_TYPE.to_owned()));
        if marks && due(&self.faults.action_markings) {
            return Err(fault());
        }
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.change()?;
        let done = self.inner.transaction(f)?;
        if due(&self.faults.commit) {
            Err(fault().into())
        } else {
            Ok(done)
        }
    }
}

pub(crate) fn faulty(stored: &Path) -> Result<(CellRuntime<Faulty>, Faults), Failure> {
    let faults = Faults::default();
    let engine = Faulty {
        inner: NativeEngine::open_unsynced(stored, StoreOptions::default())?,
        stored: stored.to_owned(),
        faults: faults.clone(),
    };
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &[],
    };
    let runtime =
        CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
            .map_err(|error| format!("{error:?}"))?;
    Ok((runtime, faults))
}

#[derive(Default)]
struct Answers {
    plain: BTreeMap<u32, Told>,
    unconfirmed: Vec<Told>,
}

impl Answers {
    fn add(&mut self, step: u32, told: Told) -> Result<(), Failure> {
        if code(&told)? == UNCONFIRMED {
            self.unconfirmed.push(told);
        } else if told.0 != 200 {
            self.plain.insert(step, told);
        }
        Ok(())
    }
}

fn at_every_call(amount: i64) -> Result<Answers, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    let (runtime, faults) = faulty(&stored)?;
    let warm = dispatched(&runtime, "operator", "warm", amount);
    assert_eq!(warm.0, 200, "{amount}: {warm:?}");
    let mut answers = Answers::default();
    for step in 0..STEPS {
        faults.call.set(Some(step));
        let told = dispatched(&runtime, "operator", &format!("step-{step}"), amount);
        if faults.call.take().is_some() {
            assert_eq!(told.0, 200, "{amount} {step}: {told:?}");
            return Ok(answers);
        }
        answers.add(step, told)?;
    }
    Err(format!("{amount}: more than {STEPS} calls").into())
}

fn a_busy_call_is_answered_with_another_try((person, start): (&str, u32)) -> Result<(), Failure> {
    let amount = 1;
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    let (runtime, faults) = faulty(&stored)?;
    faults.busy.set(true);
    let held = || match balance(&stored)? {
        RuntimeValue::Number(number) => Ok::<_, Failure>(number.to_i64()),
        other => Err(format!("{other:?}").into()),
    };
    let mut busy = 0_usize;
    for step in (start..STEPS).step_by(3) {
        let key = format!("busy-{step}");
        let left = held()?.and_then(|held| held.checked_sub(amount));
        faults.call.set(Some(step));
        let told = dispatched(&runtime, person, &key, amount);
        let reached = faults.call.take().is_none();
        if told.0 != 200 {
            assert_eq!(told.0, 503, "{person} {step}: {told:?}");
            let body: Value = serde_json::from_str(&told.2)?;
            assert_eq!(body.pointer("/refusal/retryable"), Some(&json!(true)));
            busy = busy.saturating_add(usize::from(code(&told)? == "cell.busy"));
        }
        let told = dispatched(&runtime, person, &key, amount);
        assert_eq!(told.0, 200, "{person} {step}: {told:?}");
        assert_eq!(held()?, left, "{person} {step}");
        if !reached {
            assert!(busy > 0, "{person}: nothing was busy");
            return Ok(());
        }
    }
    Err(format!("{person}: more than {STEPS} calls").into())
}

#[test]
fn a_busy_storage_asks_for_the_same_request_again() -> Result<(), Failure> {
    let cases = ["auditor", "operator"].map(|person| [0, 1, 2].map(|start| (person, start)));
    norn_testkit::finite::check_oracle(
        cases.into_iter().flatten(),
        a_busy_call_is_answered_with_another_try,
    )
}

pub(crate) fn a_failed_call_is_never_told_as_an_answer(
    stored: &Path,
    actor: &LocalActor,
    request: &HttpRequest,
    (kinds, cold): (&[bool], bool),
    kept: impl Fn(Value) -> Value,
) -> Result<(), Failure> {
    let ask = |runtime: &CellRuntime<Faulty>| -> Result<(u16, Value), Failure> {
        let answer = runtime.dispatch(request, Some(actor));
        let body = serde_json::from_str(&answer.body)?;
        Ok((answer.status, body))
    };
    let shown = |runtime: &_| ask(runtime).map(|(status, body)| (status, kept(body)));
    for busy in kinds {
        let (mut runtime, mut faults) = faulty(stored)?;
        let quiet = shown(&runtime)?;
        assert_eq!(quiet.0, 200, "{request:?}: {quiet:?}");
        let (status, code) = if *busy {
            (503, "cell.busy")
        } else {
            (500, "host.error")
        };
        let mut step = 0;
        loop {
            if cold {
                (runtime, faults) = faulty(stored)?;
            }
            faults.busy.set(*busy);
            faults.call.set(Some(step));
            let (found, body) = ask(&runtime)?;
            if faults.call.take().is_some() {
                assert_eq!((found, kept(body)), quiet, "{request:?} {step}");
                assert!(step > 0, "{request:?}: nothing was read");
                break;
            }
            let told = (found, body.get("code"), body.get("retryable"));
            let wanted = (status, Some(&json!(code)), Some(&json!(*busy)));
            assert_eq!(told, wanted, "{request:?} {step}: {body}");
            assert_eq!(shown(&runtime)?, quiet, "{request:?} {step}");
            assert!(step < STEPS, "{request:?}: more than {STEPS} calls");
            step = step.saturating_add(1);
        }
    }
    Ok(())
}

fn previewed([snapshot, closed, scoped, used, cold]: [bool; 5]) -> Result<(), Failure> {
    let role = if used { "operator" } else { "auditor" };
    let verb = if snapshot { "snapshot" } else { "capability" };
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    let mut documents: Vec<Value> = if closed {
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?
    } else {
        without_outcome()?
    };
    if scoped {
        let conditions = documents
            .iter_mut()
            .filter_map(|document| document.pointer_mut("/payload/rules")?.as_array_mut())
            .flatten()
            .find(|rule| rule.get("ruleId") == Some(&json!("disburse_vault")))
            .and_then(|rule| rule.pointer_mut("/allOf")?.as_array_mut())
            .ok_or("no rule")?;
        conditions.push(json!({"resource": {"name": "label", "op": "eq", "value": "v1"}}));
    }
    if scoped || !closed {
        drop(opened(&stored, &documents)?);
    }
    if used {
        let saved = dispatched(&opened(&stored, &[])?, role, "later", 1);
        assert_eq!(saved.0, 200, "{saved:?}");
    }
    let body = json!({
        "ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 1}, "idempotencyKey": "later"
    });
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: format!("/v2/actions/treasury.disburse/{verb}"),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
    let kinds: &[bool] = if cold { &[true] } else { &[true, false] };
    a_failed_call_is_never_told_as_an_answer(&stored, &actor, &request, (kinds, cold), |told| {
        let decision = told.pointer("/claims/decision").cloned();
        assert!(snapshot || decision == Some(json!("allow")), "{told}");
        decision.unwrap_or(told)
    })
}

#[test]
fn a_failed_call_never_changes_what_an_action_preview_says() -> Result<(), Failure> {
    let cases = (0..32_u8).map(|case| [1, 2, 4, 8, 16].map(|bit| case & bit != 0));
    norn_testkit::finite::check_oracle(cases, previewed)
}

fn balance(stored: &Path) -> Result<RuntimeValue, Failure> {
    let store = kept(stored)?;
    let vault = store.read().object(MAIN_WORLD, VAULT, "v1")?;
    let value = vault.and_then(|vault| vault.values.get("balance").cloned());
    Ok(value.ok_or("no balance")?)
}

fn at_every_commit(amount: i64, left: i64) -> Result<Answers, Failure> {
    let mut answers = Answers::default();
    for step in 0..STEPS {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("vault.sqlite");
        vault(&stored)?;
        let (runtime, faults) = faulty(&stored)?;
        faults.commit.set(Some(step));
        let told = dispatched(&runtime, "operator", KEY, amount);
        let reached = faults.commit.take().is_none();
        drop(runtime);
        if reached {
            answers.add(step, told)?;
        } else {
            assert_eq!(told.0, 200, "{amount} {step}: {told:?}");
        }
        for _repeated in [false, true] {
            let told = asked(&stored, "operator", amount)?;
            assert_eq!(told.0, 200, "{amount} {step}: {told:?}");
            assert_eq!(balance(&stored)?, left.into(), "{amount} {step}");
        }
        if !reached {
            return Ok(answers);
        }
    }
    Err(format!("{amount}: more than {STEPS} commits").into())
}

#[test]
fn a_call_or_commit_that_fails_at_any_step_is_answered_alike() -> Result<(), Failure> {
    let mut known = None;
    for [first, second] in [
        [at_every_call(1)?, at_every_call(900)?],
        [at_every_commit(1, 499)?, at_every_commit(900, 500)?],
    ] {
        assert_eq!(first.plain, second.plain);
        assert!(!first.unconfirmed.is_empty() && !second.unconfirmed.is_empty());
        for told in first.unconfirmed.into_iter().chain(second.unconfirmed) {
            assert_eq!(&told, known.get_or_insert_with(|| told.clone()));
        }
    }
    Ok(())
}

fn at_every_change(
    record: Record,
    role: &str,
    (amount, saved): (i64, u16),
) -> Result<BTreeMap<u32, Told>, Failure> {
    let mut answers = BTreeMap::new();
    for step in 0..STEPS {
        let label = format!("{record:?} {role} {amount} {step}");
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("vault.sqlite");
        vault(&stored)?;
        let before = kept(&stored)?.read().head_commit_seq()?;
        let (runtime, faults) = faulty(&stored)?;
        faults.record.set(record);
        faults.change.set(Some(step));
        let told = dispatched(&runtime, role, KEY, amount);
        let reached = faults.change.take().is_none();
        drop(runtime);
        if told.0 != saved {
            assert!(reached, "{label}: {told:?}");
            let store = kept(&stored)?;
            let read = store.read();
            let after = read.head_commit_seq()?;
            assert_eq!(after, before.saturating_add(1), "{label}: {told:?}");
            let entries = read.ledger_page(0, 10_000)?;
            let opened = |event| MarkingReveal::from_ledger_event(event).is_some();
            assert!(
                !entries.iter().any(|entry| opened(&entry.event)),
                "{label}: {told:?}"
            );
            answers.insert(step, told);
        }
        let again = asked(&stored, role, amount)?;
        assert_eq!(again.0, saved, "{label}: {again:?}");
        if !reached {
            return Ok(answers);
        }
    }
    Err(format!("{record:?} {role} {amount}: more than {STEPS} saves").into())
}

#[test]
fn a_record_changed_before_the_save_is_answered_alike() -> Result<(), Failure> {
    for record in [Record::Read, Record::Written] {
        for (role, status, saved) in [("operator", 503, [200, 200]), ("auditor", 409, [200, 422])] {
            let [first, second] =
                [(3, saved[0]), (900, saved[1])].map(|asked| at_every_change(record, role, asked));
            let (first, second) = (first?, second?);
            assert_eq!(first, second, "{record:?} {role}");
            assert!(!first.is_empty(), "{record:?} {role}: nothing was noticed");
            for told in first.values() {
                assert_eq!(told.0, status, "{record:?} {role}: {told:?}");
                assert_eq!(code(told)? == UNCONFIRMED, status == 503, "{told:?}");
            }
        }
    }
    Ok(())
}
