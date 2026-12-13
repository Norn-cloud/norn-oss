//! TIMER-ALARM-1: the hosted cell knows the time. Its deadlines run from
//! the host's clock (the Durable Object alarm, the dev host's loop) through
//! `norn_api::timers`, with no request arriving: a reservation is released
//! at its expiry, a decision past its deadline expires and moves its run, and
//! the run's retry timer fires. Every wake is at-least-once safe: delivered
//! again (a repeated alarm, a restart in between), it finds nothing due and
//! commits nothing.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "route correspondence"
)]

#[path = "../../norn-cell/tests/quantity_support/mod.rs"]
#[allow(
    dead_code,
    unreachable_pub,
    reason = "the shared quantity fixtures serve other tests too"
)]
mod quantity_support;

use std::path::Path;

use super::hosted::{ANALYTICS_SCOPE as SCOPE, AnalyticsCell as Cell, document, request};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::host::DevHost;
use norn_api::scope::CellScope;
use norn_api::timers::{DueWork, next_due, run_due};
use norn_cell::due_retry::backoff;
use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine,
};
use norn_cell::{HostStore, Model, SqliteCell, StoreOptions};
use norn_cell_do::analytics;
use norn_kernel::LogicalTime;
use norn_kernel::quantity::QuantityKey;
use norn_testkit::hegel::generators::integers;
use serde_json::{Value, json};

fn at(millis: u64) -> LogicalTime {
    LogicalTime::from_millis(millis)
}

fn marker() -> Model {
    let def = serde_json::from_value(
        json!({"name":"fixture.Marker","properties":[{"id":"label","type":{"kind":"text"}}]}),
    )
    .unwrap();
    Model::from_definitions(&[def], &[]).unwrap()
}

fn dev_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}

fn store(path: &Path) -> HostStore<NativeEngine> {
    HostStore::open(path, marker(), StoreOptions::default()).unwrap()
}

fn host(path: &Path) -> DevHost<NativeEngine> {
    DevHost::from_store(store(path), dev_scope(), |_| {
        std::collections::BTreeMap::new()
    })
    .unwrap()
}

fn held(path: &Path) -> String {
    store(path)
        .read()
        .quantity_balance(
            "main",
            "stock",
            &QuantityKey {
                account: "lot".into(),
                unit: "item".into(),
                layer: "physical".into(),
            },
        )
        .unwrap()
        .held
}

fn reserve(path: &Path, expires: u64) {
    let mut cell: SqliteCell<String, String, String, NativeEngine> =
        SqliteCell::new(store(path), dev_scope().key(), |_| String::new()).unwrap();
    cell.advance_to(at(5));
    for (key, mut request) in [
        ("define", quantity_support::define()),
        ("fund", quantity_support::post(1, "fund", "fund", 100)),
        ("reserve", quantity_support::reserve(2, "hold", 70, expires)),
    ] {
        request.balance_versions = cell
            .owner()
            .read()
            .quantity_balance_versions("main", &request)
            .unwrap();
        cell.commit_quantity(&request, key).unwrap();
    }
}

#[test]
fn a_deadline_missed_while_down_runs_once_after_a_restart() {
    crate::storage::assert_hegel(6, |case| {
        let expiry = u64::from(case.draw(integers::<u32>())).saturating_add(2_000);
        let wake = expiry.saturating_add(u64::from(case.draw(integers::<u32>())));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cell.sqlite");
        reserve(&path, expiry);
        let reopened = host(&path);
        assert_eq!(next_due(&reopened).unwrap(), Some(expiry));
        assert_eq!(
            run_due(&reopened, at(wake)).unwrap().expired_reservations,
            1
        );
        assert_eq!(run_due(&reopened, at(wake)).unwrap(), DueWork::default());
        drop(reopened);
        assert_eq!(held(&path), "0");
    });
}

const ADMIN: Option<&str> = Some("Bearer fixture:admin@runs");
const MEMBER: Option<&str> = Some("Bearer fixture:member@runs");
const FIXTURES: &[(&str, &[&str])] = &[("admin@runs", &["admin"]), ("member@runs", &["member"])];
const ROLES: [&str; 4] = ["viewer", "member", "admin", "owner"];
const ASK: &str = include_str!("../../../tools/norn-ts/fixtures/flows/ask.ir.json");
const RETRY_TIMER: &str = include_str!("../../../tools/norn-ts/fixtures/flows/retry-timer.ir.json");
const TOOL: &str = "norn.classify.whatsapp-intent";
const NOW_S: u64 = 1_800_000_000;

fn resolve(function: &str, version: u32) -> bool {
    norn_cell::builtin_registered(function, version) || (function == TOOL && version == 1)
}

fn cell_on<E: SqlEngine>(engine: E) -> Cell<E> {
    let kinds = DefinitionKinds::default()
        .with_roles(ROLES)
        .with_restater(norn_api::definition_routes::checker_restatement)
        .with_builtins(resolve);
    Cell::open(engine, FIXTURES, kinds, &[5; 32], |_, _| {}).unwrap()
}

fn call<E: SqlEngine>(
    cell: &Cell<E>,
    method: &str,
    path: &str,
    auth: Option<&str>,
    body: &str,
) -> (u16, Value) {
    document(&cell.serve(request(method, path, SCOPE, auth, NOW_S, body)))
}

fn started<E: SqlEngine>(cell: &Cell<E>, lowered: &str, flow: &str) {
    install_flow(cell, lowered, flow, "1.0.0", None);
    let (status, run) = call(
        cell,
        "POST",
        "/v1/runs",
        MEMBER,
        &json!({ "flow": flow, "runId": "run-1" }).to_string(),
    );
    assert_eq!(status, 201, "{run}");
}

fn install_flow<E: SqlEngine>(
    cell: &Cell<E>,
    lowered: &str,
    flow: &str,
    version: &str,
    expected: Option<u64>,
) {
    let artifacts: Vec<Value> = serde_json::from_str::<Vec<Value>>(lowered)
        .unwrap()
        .into_iter()
        .map(|mut artifact| {
            artifact["scope"] = json!({ "orgId": "org_demo", "environmentId": "analytics" });
            artifact
        })
        .collect();
    let mut body = json!({ "kind": "flow", "id": flow, "payload": {
        "flow": { "id": flow, "version": version, "title": "A timed flow" },
        "artifacts": artifacts } });

    let (status, admitted) = call(
        cell,
        "POST",
        "/v1/definitions:admit",
        ADMIN,
        &body.to_string(),
    );
    assert_eq!(status, 200, "{admitted}");
    assert_eq!(admitted["admitted"], json!(true), "{admitted}");
    body["signoff"] = json!({ "restatementSha256": admitted["restatementSha256"] });
    if let Some(expected) = expected {
        body["expectedVersion"] = json!(expected);
    }
    let (status, installed) = call(
        cell,
        "POST",
        "/v1/definitions:install",
        ADMIN,
        &body.to_string(),
    );
    assert_eq!(status, 200, "{installed}");
}

fn state<E: SqlEngine>(cell: &Cell<E>) -> Value {
    let (status, run) = call(cell, "GET", "/v1/runs/run-1", ADMIN, "");
    assert_eq!(status, 200, "{run}");
    run["state"].clone()
}

#[test]
fn failing_items_never_starve_a_healthy_one() {
    crate::storage::assert_hegel(4, |case| {
        let extra = usize::from(case.draw(integers::<u8>().max_value(62))).saturating_add(1);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cell.sqlite");
        let cell = cell_on(NativeEngine::open(&path, StoreOptions::default()).unwrap());
        started(&cell, ASK, "ops.approve_refund");
        let deadline = next_due(&cell.host)
            .unwrap()
            .expect("the decision's deadline");
        let other = NativeEngine::open(&path, StoreOptions::default()).unwrap();
        for index in 0..64_usize.saturating_add(extra) {
            other
            .execute(
                &format!(
                    r#"INSERT INTO "_norn_timer" ("timer_id","due","timer","commit_seq") VALUES ('stuck-{index:02}',{},'{{"bad":true}}',1)"#,
                    deadline - 1_000
                ),
                &[],
            )
            .unwrap();
        }
        drop(other);
        assert_eq!(next_due(&cell.host).unwrap(), Some(deadline - 1_000));

        let mut now = deadline;
        for attempt in 0..8 {
            let minutes = 1_u64.checked_shl(attempt).unwrap().min(60);
            let first = run_due(&cell.host, at(now)).unwrap();
            assert_eq!(
                (first.decisions, first.failed.len(), first.next),
                (0, 64, Some(now))
            );
            let second = run_due(&cell.host, at(now)).unwrap();
            assert_eq!(second.decisions, u32::from(now == deadline));
            assert_eq!(second.failed.len(), extra);
            assert_eq!(state(&cell), json!("failed_expired"));
            let delay = minutes.checked_mul(60_000).unwrap();
            now = now.checked_add(delay).unwrap();
            assert_eq!(second.next, Some(now));
            assert_eq!(next_due(&cell.host).unwrap(), Some(now));
            let idle = DueWork {
                next: Some(now),
                ..DueWork::default()
            };
            assert_eq!(run_due(&cell.host, at(now - 1)).unwrap(), idle);
        }
        for n in (0_u32..=65).chain([u32::MAX]) {
            assert_eq!(
                backoff(n, 1, u64::MAX),
                1_u64.checked_shl(n.saturating_sub(1)).unwrap_or(u64::MAX)
            );
        }
    });
}

/// DECISION-TERMINAL-1: an expiry records the step's `Expired` result in
/// the resolving commit that consumes it (P3: one transaction). When that
/// commit fails (an I/O error), nothing is recorded, but the decision never
/// vanishes: the wake keeps it due on its backoff and, after a reopen,
/// expires it again, so the run ends `failed_expired`.
#[test]
fn a_failed_expiry_commit_is_resumed_after_a_reopen() {
    crate::storage::assert_hegel(4, |case| {
        let late = u64::from(case.draw(integers::<u16>()));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cell.sqlite");
        let faults = FaultSwitch::default();
        let file = || NativeEngine::open(&path, StoreOptions::default()).unwrap();
        let cell = cell_on(FaultEngine::new(file(), faults.clone()));
        started(&cell, ASK, "ops.approve_refund");
        let deadline = next_due(&cell.host)
            .unwrap()
            .expect("the decision's deadline");
        let waiting = state(&cell);

        faults.arm(EngineFault {
            kind: EngineFaultKind::Io,
            transaction: 1,
            at_statement: 0,
        });
        let failed = run_due(&cell.host, at(deadline.saturating_add(late))).unwrap();
        assert!(faults.disarm(), "the resolving commit was faulted");
        assert_eq!(
            (failed.decisions, failed.failed.len()),
            (0, 1),
            "{failed:?}"
        );
        assert_eq!(state(&cell), waiting);
        let retry = deadline.saturating_add(late) + norn_api::timers::STUCK_RETRY_MS;
        assert_eq!(failed.next, Some(retry));
        assert_eq!(next_due(&cell.host).unwrap(), Some(retry));
        drop(cell);

        let reopened = cell_on(file());
        assert_eq!(next_due(&reopened.host).unwrap(), Some(retry));
        assert!(!run_due(&reopened.host, at(retry - 1)).unwrap().committed());
        let resumed = run_due(&reopened.host, at(retry)).unwrap();
        assert_eq!(resumed.decisions, 1, "{resumed:?}");
        assert_eq!(state(&reopened), json!("failed_expired"));
        assert_eq!(next_due(&reopened.host).unwrap(), None);
        assert_eq!(
            run_due(&reopened.host, at(retry)).unwrap(),
            DueWork::default()
        );
    });
}

fn retry_timer() -> String {
    RETRY_TIMER
        .replace("billing.charge_card", TOOL)
        .replace("functionVersion: '1.0.0'", "functionVersion: '1'")
}

#[test]
fn a_flow_timer_runs_under_its_runs_pinned_rule() {
    crate::storage::assert_hegel(4, |case| {
        let invoice: &str = &format!(
            "command-{}",
            case.draw(norn_testkit::hegel::generators::integers::<u32>())
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cell.sqlite");
        let file = || NativeEngine::open(&path, StoreOptions::default()).unwrap();
        let cell = cell_on(file());
        let v1 = retry_timer().replace("inv-1", invoice);
        started(&cell, &v1, "billing.retry_timer");
        assert_eq!(state(&cell), json!("sleeping_settle"));
        let v2 = v1.replace(invoice, "inv-2").replace("1.0.0", "1.1.0");
        assert_ne!(v1, v2);
        install_flow(&cell, &v2, "billing.retry_timer", "1.1.0", Some(1));

        let due = next_due(&cell.host).unwrap().expect("the sleep's timer");
        let fired = run_due(&cell.host, at(due)).unwrap();
        assert_eq!(fired.timers, 1, "{fired:?}");
        assert_eq!(state(&cell), json!("awaiting_retry_charge_attempt_1"));
        drop(cell);

        let store = analytics::provision(file(), &analytics::analytics_scope())
            .unwrap()
            .store;
        let head = store.read().head_command().unwrap().expect("the charge");
        let charged = serde_json::to_value(&head.command.command).unwrap();
        assert_eq!(
            charged.pointer("/payload/input/charge/invoiceId"),
            Some(&json!(invoice)),
            "{charged}"
        );
    });
}

fn keyed_store(path: &Path) -> HostStore<NativeEngine> {
    static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    let key = *KEY.get_or_init(|| {
        let mut key = [0_u8; 32];
        getrandom::fill(&mut key).unwrap();
        key
    });
    let options = StoreOptions {
        checkpoint_key: Some(norn_cell::CheckpointKey::from_bytes(key)),
        ..StoreOptions::default()
    };
    HostStore::open(path, marker(), options).unwrap()
}

#[test]
fn the_history_scrub_runs_on_the_due_work_clock() {
    crate::storage::assert_hegel(3, |case| {
        let history = u64::from(case.draw(integers::<u8>())).saturating_add(300);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cell.sqlite");
        {
            let mut cell: SqliteCell<String, String, String, NativeEngine> =
                SqliteCell::new(keyed_store(&path), dev_scope().key(), |_| String::new()).unwrap();
            cell.advance_to(at(5));
            let mut requests = vec![("define".to_owned(), quantity_support::define())];
            requests.extend((1..=history).map(|n| {
                (
                    format!("post-{n}"),
                    quantity_support::post(n, &format!("p{n}"), "fund", 1),
                )
            }));
            for (key, mut request) in requests {
                request.balance_versions = cell
                    .owner()
                    .read()
                    .quantity_balance_versions("main", &request)
                    .unwrap();
                cell.commit_quantity(&request, &key).unwrap();
            }
        }
        let host = DevHost::from_store(keyed_store(&path), dev_scope(), |_| {
            std::collections::BTreeMap::new()
        })
        .unwrap();
        assert_eq!(
            next_due(&host).unwrap(),
            Some(0),
            "the scrub is due at once"
        );
        let mut wakes = 0_u32;
        while next_due(&host).unwrap() == Some(0) {
            let work = run_due(&host, at(10)).unwrap();
            assert!(work.failed.is_empty(), "{work:?}");
            if next_due(&host).unwrap() == Some(0) {
                assert_eq!(
                    work.next,
                    Some(10 + norn_api::timers::SCRUB_PAUSE_MS),
                    "a step asks for the next wake a moment later"
                );
            }
            wakes += 1;
            assert!(wakes < 1_000, "the scrub never ended");
        }
        assert!(wakes > 1, "the scrub ran in bounded steps, not one");
        assert_eq!(next_due(&host).unwrap(), None, "nothing is due after it");
    });
}
