use super::{CellRuntime, HttpRequest, LocalCellPacks, PLAN_WAIT};
use crate::cell_definitions::{
    APPLY_PATH, PLAN_PATH, apply_definitions, check_change, codes::BUSY,
};
use crate::object_query::ObjectQueryParams;
use crate::policy::{LocalActor, with_actor};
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
        match self.cell.plan_within(
            limit,
            &self.scope,
            Some(actor),
            super::delta::Upload::Plain(&body),
        ) {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Plainly,
    Reviewed,
    ReviewedWithADatedLaw,
}

fn with_a_dated_law(name: &str) -> [Value; 2] {
    let text = json!({"kind": "text", "maxBytes": 160});
    let label = json!({"id": "label", "type": {"kind": "text"}, "constraints": {"maxLength": 40}});
    let law = json!({
        "ruleId": format!("demo.{name}.open"), "ruleVersion": "3", "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": format!("demo.{name}"), "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": text,
                "op": {"kind": "read", "path": {"alias": "self", "property": "label"}}},
            {"id": 1, "ty": text, "op": {"kind": "read-setting", "key": "demo.closed"}},
            {"id": 2, "ty": {"kind": "bool"},
                "op": {"kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1}},
        ]}},
    });
    let entity = json!({
        "entityVersion": "2.0",
        "objectType": {"name": format!("demo.{name}"), "properties": [label]},
        "extensions": {"norn.v2/1.0.0": {"laws": [law]}},
    });
    let setting = json!({
        "settingVersion": "0.1", "settingKey": "demo.closed", "valueType": "text",
        "value": "closed", "effectiveFrom": "1970-01-01T00:00:00Z",
        "review": {"state": "draft"}, "scopeRequired": [],
    });
    [
        artifact(name, "entity", &entity),
        artifact("closed", "setting", &setting),
    ]
}

fn applying_checks_beside_a_read(name: &str, later: u64, asked: Asked) -> Test {
    const DAY_MS: u64 = 86_400_000;
    let f = Fixture::new()?;
    let checked_at = f.cell.clock_ms();
    let later = checked_at.saturating_add(later);
    let artifacts = match asked {
        Asked::Plainly | Asked::Reviewed => vec![entity(name)],
        Asked::ReviewedWithADatedLaw => with_a_dated_law(name).to_vec(),
    };
    let context = (asked != Asked::Plainly).then(|| "a".repeat(64));
    let body = |version: u64, snapshot: Option<String>| {
        json!({
            "artifacts": artifacts, "expectedVersion": version,
            "impactContext": context, "expectedSnapshot": snapshot,
        })
        .to_string()
    };
    let plan = f
        .cell
        .plan_definitions(&f.scope, Some(&f.owner), &body(f.version, None));
    let snapshot = said(plan)?.impact_snapshot;
    let wanted = body(f.version, snapshot.clone());
    let stale = body(f.version.saturating_add(1), snapshot);
    let send = |body: &str| {
        let sent = f.cell.apply_definitions(&f.scope, Some(&f.owner), body);
        sent.map(drop).map_err(|told| told.status)
    };
    let applied = std::thread::scope(|threads| -> Test<Result<(), u16>> {
        let epoch = &f.cell.definitions_epoch;
        let reading = epoch.read();
        let refused = threads.spawn(|| send(&stale));
        let answered = until(|| refused.is_finished());
        let applied = answered.then(|| threads.spawn(|| send(&wanted)));
        let ready = until(|| epoch.try_read().is_err());
        let waited = applied
            .as_ref()
            .is_some_and(|applied| !applied.is_finished());
        assert_eq!(f.cell.advance_clock_to(later), later);
        drop(reading);
        let refused = refused.join().map_err(|_panic| "the change panicked")?;
        assert_eq!(refused, Err(409));
        assert!(answered && ready && waited, "{answered} {ready} {waited}");
        let applied = applied.ok_or("no change")?.join();
        Ok(applied.map_err(|_panic| "the change panicked")?)
    })?;
    let same_day = checked_at.div_euclid(DAY_MS) == later.div_euclid(DAY_MS);
    if asked == Asked::ReviewedWithADatedLaw && !same_day {
        assert_eq!(applied, Err(409));
        assert_eq!(f.active()?, f.version);
        return Ok(());
    }
    assert_eq!(applied, Ok(()));
    assert_eq!(f.active()?, f.version.saturating_add(1));
    let installed = said(f.cell.host.active_definitions())?.ok_or("no definitions")?;
    assert_eq!(installed.installed_at, later);
    Ok(())
}

#[hegel::test(crate::hegel_cases(4))]
fn a_change_is_checked_beside_reads_and_installed_after_them(tc: hegel::TestCase) {
    let name = tc.draw(gs::from_regex("[A-H][a-z]{3,8}").fullmatch(true));
    let same_day = tc.draw(crate::ints(1_000_u64, 80_000_000));
    let next_days = tc.draw(crate::ints(86_400_000_u64, 1_000_000_000));
    for later in [same_day, next_days] {
        for asked in [
            Asked::Plainly,
            Asked::Reviewed,
            Asked::ReviewedWithADatedLaw,
        ] {
            let outcome = applying_checks_beside_a_read(&name, later, asked);
            assert!(outcome.is_ok(), "{asked:?} {later} {outcome:?}");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meanwhile {
    Nothing,
    AnotherSave,
    OtherDefinitions,
}

#[derive(Debug, Clone, Copy)]
struct Again {
    same: bool,
    reviewed: bool,
    allowed: bool,
    meanwhile: Meanwhile,
}

fn save_an_event(f: &Fixture) -> Test {
    with_actor(Some(&f.owner), || {
        let mut cell = said(f.cell.host.cell())?;
        let note = norn_ir::RuntimeValue::from_json(json!({"type": "note.kept"}))?;
        cell.record_privacy_event("another-save", note)?;
        Ok(())
    })
}

fn a_checked_change_is_asked_again(name: &str, again: Again) -> Test {
    let mut f = Fixture::new()?;
    assert_eq!(f.sent(Route::Apply, &f.owner, "Item").0, 200);
    f.version = f.active()?;
    let name = if again.same { "Item" } else { name };
    let body = |snapshot: Option<String>| {
        json!({
            "artifacts": [entity(name)], "expectedVersion": f.version,
            "impactContext": again.reviewed.then(|| "a".repeat(64)),
            "expectedSnapshot": snapshot,
        })
        .to_string()
    };
    let plan = f
        .cell
        .plan_definitions(&f.scope, Some(&f.owner), &body(None));
    let plan = said(plan)?;
    assert_eq!(plan.unchanged, again.same);
    let body = body(plan.impact_snapshot);
    let checked = {
        let turn = said(f.cell.definition_turn())?;
        said(with_actor(Some(&f.owner), || {
            let (host, now) = (&f.cell.host, f.cell.clock_ms());
            check_change(host, &f.scope, Some(&f.owner.user_id), &body, now, &turn)
        }))?
    };
    match again.meanwhile {
        Meanwhile::Nothing => {}
        Meanwhile::AnotherSave => save_an_event(&f)?,
        Meanwhile::OtherDefinitions => {
            assert_eq!(f.sent(Route::Apply, &f.owner, "Zebra").0, 200);
        }
    }
    let before = f.active()?;
    let member = LocalActor::new("test-member", vec!["member".to_owned()]).attested();
    let actor = if again.allowed { &f.owner } else { &member };
    let told = with_actor(Some(actor), || {
        let (host, now) = (&f.cell.host, f.cell.clock_ms());
        apply_definitions(host, &f.scope, Some(&actor.user_id), checked, now)
    });
    let moved = match again.meanwhile {
        Meanwhile::Nothing => false,
        Meanwhile::AnotherSave => again.reviewed,
        Meanwhile::OtherDefinitions => true,
    };
    let wanted = match (again.allowed, moved) {
        (false, _) => Err(403),
        (true, true) => Err(409),
        (true, false) => Ok(()),
    };
    assert_eq!(told.map(drop).map_err(|refusal| refusal.status), wanted);
    let installed = wanted.is_ok() && !again.same;
    assert_eq!(f.active()?, before.saturating_add(u64::from(installed)));
    Ok(())
}

#[hegel::test(crate::hegel_cases(2))]
fn a_checked_change_needs_the_right_and_the_same_state_again(tc: hegel::TestCase) {
    let name = tc.draw(gs::from_regex("[A-H][a-z]{3,8}").fullmatch(true));
    for meanwhile in [
        Meanwhile::Nothing,
        Meanwhile::AnotherSave,
        Meanwhile::OtherDefinitions,
    ] {
        for number in 0_u8..8 {
            let again = Again {
                same: number & 1 != 0,
                reviewed: number & 2 != 0,
                allowed: number & 4 != 0,
                meanwhile,
            };
            let outcome = a_checked_change_is_asked_again(&name, again);
            assert!(outcome.is_ok(), "{again:?} {outcome:?}");
        }
    }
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
fn concurrent_tenants_share_unscoped_compilation() -> Test {
    norn_testkit::finite::check_oracle(["Shared", "Common"], |name| -> Test {
        let mut item = entity(name);
        item["scope"] = json!({});
        let artifacts = [serde_json::value::to_raw_value(&item)?];
        let packs = LocalCellPacks {
            base_artifacts: &artifacts,
            ..LocalCellPacks::default()
        };
        let barrier = std::sync::Barrier::new(2);
        let open = |org: &str| -> Test<_> {
            let scope = CellScope {
                org_id: org.into(),
                environment_id: "dev".into(),
            };
            barrier.wait();
            let cell = said(Cell::open_engine(
                NativeEngine::open_in_memory()?,
                scope,
                1_000,
                &packs,
                None,
            ))?;
            let pack = cell.host.compiled_pack().ok_or("pack")?;
            let store = said(cell.host.cell())?.owner().model().clone();
            assert!(
                store.shares_compilation(pack.model()),
                "store kept own model"
            );
            Ok((pack, store))
        };
        std::thread::scope(|s| -> Test {
            let peer = s.spawn(|| open("org_other").map_err(|error| error.to_string()));
            let (first, left) = open("org_demo")?;
            let (second, right) = peer.join().expect("provisioned")?;
            assert!(left.shares_compilation(&right));
            assert!(first.model().shares_compilation(second.model()));
            Ok(())
        })
    })
}

#[test]
fn shared_definitions_do_not_share_an_install_or_an_authorization() -> Test {
    norn_testkit::finite::check_oracle(["Desk", "Inbox"], |name| -> Test {
        let first = Fixture::new()?;
        let second = Fixture::new()?;
        let original = first.cell.host.compiled_pack().ok_or("first pack")?;
        let peer = second.cell.host.compiled_pack().ok_or("second pack")?;
        assert!(std::sync::Arc::ptr_eq(&original, &peer));
        for fixture in [&first, &second] {
            assert!(
                said(fixture.cell.host.cell())?
                    .owner()
                    .model()
                    .shares_compilation(original.model()),
                "initial store kept own model"
            );
        }
        let stranger = LocalActor::new("other", Vec::new());
        assert_ne!(second.sent(Route::Apply, &stranger, name).0, 200);
        assert_eq!(first.sent(Route::Apply, &first.owner, name).0, 200);
        let changed = first.cell.host.compiled_pack().ok_or("new pack")?;
        assert!(!std::sync::Arc::ptr_eq(&original, &changed));
        assert_eq!(
            said(second.cell.active_definitions_version())?,
            Some(second.version)
        );
        let still = second.cell.host.compiled_pack().ok_or("peer pack")?;
        assert!(std::sync::Arc::ptr_eq(&peer, &still));
        assert_eq!(second.sent(Route::Apply, &second.owner, name).0, 200);
        for fixture in [&first, &second] {
            assert!(
                said(fixture.cell.host.cell())?
                    .owner()
                    .model()
                    .shares_compilation(changed.model()),
                "updated store kept own model"
            );
        }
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

#[test]
fn restored_requests_obey_the_same_admission_and_install_rules() -> Test {
    use super::delta::{CODING, DIGEST, MISS, OFFER};
    use crate::uploads::sha256_hex;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    norn_testkit::finite::check_oracle(["Desk", "Inbox"], |name| -> Test {
        let f = Fixture::new()?;
        let reference = Fixture::new()?;
        let plan = json!({"artifacts":[entity(name)]}).to_string();
        let base = sha256_hex(plan.as_bytes());
        let mut req = HttpRequest {
            method: "POST".to_owned(),
            path: PLAN_PATH.to_owned(),
            query: "orgId=org_demo&environmentId=dev".to_owned(),
            headers: BTreeMap::from([(OFFER.to_owned(), vec![CODING.to_owned()])]),
            body: plan.clone(),
        };
        let response = f.cell.dispatch(&req, Some(&f.owner));
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(response.header(DIGEST), Some(base.as_str()));
        let prefix = plan.len().saturating_sub(1);
        let tail = format!(r#","expectedVersion":{}}}"#, f.version);
        let full = format!("{}{tail}", plan.get(..prefix).ok_or("short plan")?);
        let mut delta = json!({
            "base":base, "target":sha256_hex(full.as_bytes()), "bytes":full.len(),
            "prefix":prefix, "suffix":0, "replacement":URL_SAFE_NO_PAD.encode(&tail),
        });
        req.path = APPLY_PATH.to_owned();
        req.headers = BTreeMap::from([("content-encoding".to_owned(), vec![CODING.to_owned()])]);
        req.body = delta.to_string();
        let sent = |actor: &LocalActor, request: &HttpRequest| {
            let response = f.cell.dispatch(request, Some(actor));
            let body: Value = serde_json::from_str(&response.body).unwrap_or_default();
            (
                response.status,
                body.get("code").cloned().unwrap_or_default(),
            )
        };
        let other = LocalActor::owner("peer").attested();
        let missed = (409, json!(MISS));
        assert_eq!(sent(&other, &req), missed, "other caller read plan");
        assert_eq!(sent(&LocalActor::new("other", Vec::new()), &req).0, 403);
        assert_eq!(
            reference.cell.dispatch(&req, Some(&reference.owner)).status,
            409
        );
        for (key, wrong) in [
            ("base", json!("wrong")),
            ("target", json!("wrong")),
            ("prefix", json!(usize::MAX)),
            ("suffix", json!(usize::MAX)),
            ("replacement", json!("!")),
        ] {
            let field = delta.get_mut(key).ok_or("field")?;
            let saved = std::mem::replace(field, wrong);
            req.body = delta.to_string();
            assert_eq!(sent(&f.owner, &req), missed, "accepted wrong {key}");
            *delta.get_mut(key).ok_or("field")? = saved;
        }
        let mut oversized = delta.clone();
        *oversized.get_mut("bytes").ok_or("bytes")? =
            json!(crate::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES.saturating_add(1));
        req.body = oversized.to_string();
        assert_eq!(sent(&f.owner, &req).0, 413, "oversized result");
        assert_eq!(said(f.cell.active_definitions_version())?, Some(f.version));
        req.body = delta.to_string();
        let mut plain = req.clone();
        plain.headers.clear();
        plain.body = full;
        let expected = reference.cell.dispatch(&plain, Some(&reference.owner));
        let applied = f.cell.dispatch(&req, Some(&f.owner));
        assert_eq!(applied.status, 200, "{}", applied.body);
        assert_eq!(applied.body, expected.body);
        assert_eq!(sent(&f.owner, &req), (409, json!("defs.stale")));
        f.cell.shrink_memory();
        assert_eq!(sent(&f.owner, &req), missed, "kept evicted plan");
        Ok(())
    })
}
