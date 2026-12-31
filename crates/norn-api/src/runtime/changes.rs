use super::{CellRuntime, HttpRequest, LocalCellPacks, PLAN_WAIT};
use crate::cell_definitions::{APPLY_PATH, PLAN_PATH, codes::BUSY};
use crate::object_query::ObjectQueryParams;
use crate::policy::LocalActor;
use crate::provision::{PROVISION_PATH, TrustedBase, codes::PROVISION_CONFLICT};
use crate::refusal::Refusal;
use crate::scope::{CellScope, ScopeQuery};
use hegel::generators as gs;
use norn_cell::engine::NativeEngine;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

type Cell = CellRuntime<NativeEngine>;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Told = (u16, Value, Value);

const LONG: Duration = Duration::from_mins(1);
const SOON: Duration = Duration::from_secs(20);

fn until(done: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while !done() && started.elapsed() < SOON {
        std::thread::sleep(Duration::from_millis(1));
    }
    done()
}

fn said<T>(outcome: Result<T, Refusal>) -> Test<T> {
    outcome.map_err(|refusal| refusal.explanation.into())
}

fn artifact(name: &str, kind: &str, payload: &Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": format!("demo.{name}.{kind}"), "kind": kind,
        "name": name, "namespace": "demo",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "version": "1.0.0",
        "lifecycle": "draft", "provenance": {"source": "authoring_sdk"}, "dependencies": [],
        "payload": payload,
    })
}

fn entity(name: &str) -> Value {
    artifact(
        name,
        "entity",
        &json!({"entityVersion": "2.0", "objectType": {
            "name": format!("demo.{name}"),
            "properties": [{"id": "label", "type": {"kind": "text"}}],
        }}),
    )
}

struct Fixture {
    cell: Cell,
    base: String,
    version: u64,
    scope: ScopeQuery,
    owner: LocalActor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Plan,
    Apply,
    Provision,
}

const ROUTES: [Route; 3] = [Route::Plan, Route::Apply, Route::Provision];

impl Fixture {
    fn new() -> Test<Self> {
        let policy = artifact(
            "desk",
            "policy",
            &json!({"accessVersion": "0.1", "policyId": "demo.desk", "rules": [{
                "ruleId": "item", "actions": ["norn.read"], "resourceType": "demo.Item",
                "scope": {"dimensions": ["org", "environment"]},
                "allOf": [{"role": {"anyOf": ["owner"]}}],
            }]}),
        );
        let app_artifacts = [entity("Item"), policy]
            .iter()
            .map(serde_json::value::to_raw_value)
            .collect::<Result<Vec<_>, _>>()?;
        let packs = LocalCellPacks {
            app_artifacts: &app_artifacts,
            ..LocalCellPacks::default()
        };
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let base = TrustedBase::from_values(Vec::new())?;
        let sha256 = base.sha256().to_owned();
        let engine = NativeEngine::open_in_memory()?;
        let cell =
            said(Cell::open_engine(engine, scope, 1_000, &packs, None))?.with_trusted_base(base);
        let (_, scope) = cell.startup_owner();
        Ok(Self {
            version: said(cell.active_definitions_version())?.ok_or("no version")?,
            base: sha256,
            owner: LocalActor::owner("casey").attested(),
            scope,
            cell,
        })
    }

    fn body(&self, route: Route, name: &str) -> String {
        let artifacts = [entity(name)];
        match route {
            Route::Plan | Route::Apply => {
                json!({"artifacts": artifacts, "expectedVersion": self.version})
            }
            Route::Provision => json!({"artifacts": artifacts, "baseSha256": self.base}),
        }
        .to_string()
    }

    fn sent(&self, route: Route, actor: &LocalActor, name: &str) -> Told {
        let request = HttpRequest {
            method: "POST".to_owned(),
            path: match route {
                Route::Plan => PLAN_PATH,
                Route::Apply => APPLY_PATH,
                Route::Provision => PROVISION_PATH,
            }
            .to_owned(),
            query: "orgId=org_demo&environmentId=dev".to_owned(),
            headers: BTreeMap::new(),
            body: self.body(route, name),
        };
        let answer = self.cell.dispatch(&request, Some(actor));
        let body: Value = serde_json::from_str(&answer.body).unwrap_or_default();
        (
            answer.status,
            body.get("code").cloned().unwrap_or_default(),
            body.get("retryable").cloned().unwrap_or_default(),
        )
    }

    fn planned(&self, limit: Duration, actor: &LocalActor, name: &str) -> Told {
        let body = self.body(Route::Plan, name);
        match self
            .cell
            .plan_within(limit, &self.scope, Some(actor), &body)
        {
            Ok(_) => (200, Value::Null, Value::Null),
            Err(refusal) => (
                refusal.status,
                json!(refusal.code),
                json!(refusal.retryable),
            ),
        }
    }

    fn reads(&self) -> bool {
        let query = ObjectQueryParams::default();
        self.cell
            .query_objects(&self.scope, Some(&self.owner), "demo.Item", &query)
            .is_ok()
    }

    fn active(&self) -> Test<u64> {
        said(self.cell.active_definitions_version())?.ok_or_else(|| "no version".into())
    }

    fn without_waiting(&self, ask: impl FnOnce() -> Told + Send) -> Test<Option<Told>> {
        std::thread::scope(|threads| {
            let turn = said(self.cell.definition_turn())?;
            let reading = self.cell.definitions_epoch.read();
            let asked = threads.spawn(ask);
            let _ended = until(|| asked.is_finished() || self.cell.changes.someone_waits());
            let answered = asked.is_finished();
            drop((reading, turn));
            let told = asked.join().map_err(|_panic| "the request panicked")?;
            Ok(answered.then_some(told))
        })
    }
}

fn busy() -> Told {
    (503, json!(BUSY), json!(true))
}

fn apply_and_provision_never_wait(name: &str) -> Test {
    let f = Fixture::new()?;
    for route in [Route::Apply, Route::Provision] {
        let told = f.without_waiting(|| f.sent(route, &f.owner, name))?;
        assert_eq!(told, Some(busy()), "{route:?}");
        assert_eq!(f.active()?, f.version, "{route:?}");
    }
    let (status, code, _) = f.sent(Route::Provision, &f.owner, name);
    assert_eq!((status, code), (409, json!(PROVISION_CONFLICT)));
    assert_eq!(f.sent(Route::Apply, &f.owner, name).0, 200);
    assert_eq!(f.active()?, f.version.saturating_add(1));
    Ok(())
}

#[hegel::test(crate::hegel_cases(4))]
fn apply_and_provision_are_told_at_once_and_change_nothing(tc: hegel::TestCase) {
    let name = tc.draw(gs::from_regex("[A-H][a-z]{3,8}").fullmatch(true));
    let outcome = apply_and_provision_never_wait(&name);
    assert!(outcome.is_ok(), "{outcome:?}");
}

fn one_plan_waits(limit: Duration) -> Test {
    let f = Fixture::new()?;
    std::thread::scope(|threads| -> Test {
        let turn = said(f.cell.definition_turn())?;
        let waiting = threads.spawn(|| f.planned(LONG, &f.owner, "Note"));
        assert!(until(|| f.cell.changes.someone_waits()));
        assert!(f.cell.definitions_epoch.try_write().is_ok());
        let started = Instant::now();
        assert_eq!(f.planned(LONG, &f.owner, "Other"), busy());
        assert!(started.elapsed() < SOON);
        for route in [Route::Apply, Route::Provision] {
            assert_eq!(f.sent(route, &f.owner, "Other"), busy(), "{route:?}");
        }
        assert!(f.reads());
        assert!(f.cell.changes.someone_waits());
        drop(turn);
        assert_eq!(waiting.join().map_err(|_panic| "the plan panicked")?.0, 200);
        Ok(())
    })?;
    let turn = said(f.cell.definition_turn())?;
    assert_eq!(f.planned(limit, &f.owner, "Note"), busy());
    assert!(!f.cell.changes.someone_waits());
    drop(turn);
    assert_eq!(f.planned(limit, &f.owner, "Note").0, 200);
    assert_eq!(f.active()?, f.version);
    Ok(())
}

#[hegel::test(crate::hegel_cases(4))]
fn one_plan_waits_for_its_turn_while_reads_go_on(tc: hegel::TestCase) {
    let limit = Duration::from_millis(tc.draw(crate::ints(0_u64, 20)));
    let outcome = one_plan_waits(limit);
    assert!(outcome.is_ok(), "{outcome:?}");
}

fn a_sent_plan_waits() -> Test {
    let f = Fixture::new()?;
    std::thread::scope(|threads| -> Test {
        let turn = said(f.cell.definition_turn())?;
        let (f, started) = (&f, Instant::now());
        let waiting =
            threads.spawn(move || (f.sent(Route::Plan, &f.owner, "Note"), started.elapsed()));
        let waits = until(|| f.cell.changes.someone_waits());
        let ended = until(|| waiting.is_finished());
        drop(turn);
        let (told, took) = waiting.join().map_err(|_panic| "the plan panicked")?;
        assert!(waits && ended);
        assert_eq!(told, busy());
        assert!(took >= PLAN_WAIT);
        Ok(())
    })
}

#[test]
fn a_sent_plan_stops_waiting_after_its_limit() {
    let settings = crate::hegel_cases(1).test_cases(1);
    hegel::Hegel::new(|_| {
        let outcome = a_sent_plan_waits();
        assert!(outcome.is_ok(), "{outcome:?}");
    })
    .settings(settings)
    .run();
}

fn without_the_right(role: &str) -> Test {
    let f = Fixture::new()?;
    let actor = LocalActor::new("robin", vec![role.to_owned()]).attested();
    let ask = |route| match route {
        Route::Plan => f.planned(Duration::from_millis(1), &actor, "Note"),
        Route::Apply | Route::Provision => f.sent(route, &actor, "Note"),
    };
    for route in ROUTES {
        let free = ask(route);
        assert_eq!(free.0, 403, "{route:?}");
        assert_eq!(
            f.without_waiting(|| ask(route))?,
            Some(free),
            "{route:?} {role}"
        );
    }
    assert_eq!(f.active()?, f.version);
    Ok(())
}

#[hegel::test(crate::hegel_cases(6))]
fn a_caller_without_the_right_is_told_the_same_whether_a_change_runs(tc: hegel::TestCase) {
    let role = tc.draw(gs::sampled_from(vec!["member", "viewer", "clerk"]));
    let outcome = without_the_right(role);
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Change(Route),
    Read,
    Timers,
    StartupCheck,
}

fn all_at_once(requests: &[Request]) -> Test {
    let f = Fixture::new()?;
    let told = std::thread::scope(|threads| {
        let running: Vec<_> = requests
            .iter()
            .enumerate()
            .map(|(index, request)| {
                let f = &f;
                threads.spawn(move || match request {
                    Request::Change(route) => f.sent(*route, &f.owner, &format!("Note{index}")).0,
                    Request::Read => u16::from(f.reads()),
                    Request::Timers => u16::from(f.cell.run_due_timers().is_ok()),
                    Request::StartupCheck => u16::from(f.cell.marked_parts().is_empty()),
                })
            })
            .collect();
        running
            .into_iter()
            .map(|request| request.join().map_err(|_panic| "a request panicked"))
            .collect::<Result<Vec<_>, _>>()
    })?;
    let mut installed = 0_u64;
    for (request, told) in requests.iter().zip(&told) {
        let expected: &[u16] = match request {
            Request::Change(Route::Plan) => &[200, 503],
            Request::Change(Route::Apply) => &[200, 409, 503],
            Request::Change(Route::Provision) => &[409, 503],
            Request::Read | Request::Timers | Request::StartupCheck => &[1],
        };
        assert!(expected.contains(told), "{request:?} {told}");
        if *request == Request::Change(Route::Apply) && *told == 200 {
            installed = installed.saturating_add(1);
        }
    }
    assert!(installed <= 1);
    assert_eq!(f.active()?, f.version.saturating_add(installed));
    assert!(f.cell.definition_turn().is_ok());
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn changes_reads_timers_and_the_startup_check_all_finish(tc: hegel::TestCase) {
    let requests = vec![
        Request::Change(Route::Plan),
        Request::Change(Route::Apply),
        Request::Change(Route::Provision),
        Request::Read,
        Request::Timers,
        Request::StartupCheck,
    ];
    let requests = tc.draw(gs::vecs(gs::sampled_from(requests)).min_size(3).max_size(8));
    let outcome = all_at_once(&requests);
    assert!(outcome.is_ok(), "{outcome:?}");
}
