use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, MAIN_WORLD, StoreOptions};
use norn_ir::RuntimeValue;
use serde_json::{Value, json};

use crate::carried_markings::{Failure, VAULT, filled, kept, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};

const KEY: &str = "once";
const UNCONFIRMED: &str = "action.save_unconfirmed";
const STEPS: u32 = 4096;
const AMOUNTS: [i64; 2] = [3, 900];
const CALLS: &str = "\"o:norn.ActionCall\"";
const VAULTS: &str = "\"o:treasury.Vault\"";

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
    let engine = NativeEngine::open(stored, StoreOptions::default())?;
    Ok(engine.execute_batch(change)?)
}

type Told = (u16, Vec<(String, String)>, String);

fn dispatched<E: SqlEngine>(runtime: &CellRuntime<E>, role: &str, key: &str, amount: i64) -> Told {
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: "/v2/actions/treasury.disburse".to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: json!({
            "ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": amount},
            "idempotencyKey": key
        })
        .to_string(),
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
    let index = format!("CREATE UNIQUE INDEX single ON {VAULTS} (\"p:balance\");");
    let fault = format!(
        "CREATE TRIGGER fault BEFORE INSERT ON {CALLS} BEGIN SELECT RAISE(ABORT, 'fault'); END;"
    );
    let mut answers = Vec::new();
    for (change, undo, amounts, known) in [
        (
            index.as_str(),
            "DROP INDEX single;",
            &AMOUNTS[..1],
            (409, "action.write.unique_conflict"),
        ),
        (
            fault.as_str(),
            "DROP TRIGGER fault;",
            &AMOUNTS[..],
            (500, "decision.host"),
        ),
    ] {
        for amount in amounts {
            let directory = tempfile::tempdir()?;
            let stored = directory.path().join("vault.sqlite");
            vault(&stored)?;
            altered(&stored, change)?;
            let before = kept(&stored)?.read().head_commit_seq()?;
            let told = asked(&stored, "operator", *amount)?;
            assert_eq!(told.0, 503, "{amount}: {told:?}");
            assert_eq!(code(&told)?, UNCONFIRMED, "{amount}: {told:?}");
            let body: Value = serde_json::from_str(&told.2)?;
            assert_eq!(body.pointer("/refusal/retryable"), Some(&json!(true)));
            answers.push(told);
            let told = asked(&stored, "auditor", *amount)?;
            assert_eq!((told.0, code(&told)?.as_str()), known, "{amount}: {told:?}");
            assert_eq!(kept(&stored)?.read().head_commit_seq()?, before, "{amount}");
            altered(&stored, undo)?;
            let told = asked(&stored, "operator", *amount)?;
            assert_eq!(told.0, 200, "{amount}: {told:?}");
        }
    }
    let first = answers.first().ok_or("no answer")?;
    assert!(answers.iter().all(|answer| answer == first), "{answers:#?}");
    Ok(())
}

type Left = Rc<Cell<Option<u32>>>;

fn due(left: &Left) -> bool {
    let now = left.get();
    left.set(now.and_then(|left| left.checked_sub(1)));
    now == Some(0)
}

fn fault() -> CellError {
    CellError::Engine("injected fault".to_owned())
}

#[derive(Default, Clone)]
struct Faults {
    call: Left,
    commit: Left,
}

struct Faulty {
    inner: NativeEngine,
    faults: Faults,
}

impl Faulty {
    fn step(&self) -> Result<(), CellError> {
        if due(&self.faults.call) {
            Err(fault())
        } else {
            Ok(())
        }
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
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        let done = self.inner.transaction(f)?;
        if due(&self.faults.commit) {
            Err(fault().into())
        } else {
            Ok(done)
        }
    }
}

fn faulty(stored: &Path) -> Result<(CellRuntime<Faulty>, Faults), Failure> {
    let faults = Faults::default();
    let engine = Faulty {
        inner: NativeEngine::open(stored, StoreOptions::default())?,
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
