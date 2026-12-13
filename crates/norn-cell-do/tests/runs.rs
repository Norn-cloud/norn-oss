//! RUN-ROUTES-1 through the DO fetch dispatch: a run of a flow installed
//! after the cell opened starts once, reads back with its step timeline under
//! the ordinary Values read gate, and is started only by the declared run
//! starters. A run the caller may not read is indistinguishable from an
//! absent one, and a step the cell cannot move itself waits, never errs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "route correspondence"
)]

use super::hosted::{ANALYTICS_SCOPE as SCOPE, AnalyticsCell as Cell, NOW, document, request};
use serde_json::{Value, json};

const ADMIN: Option<&str> = Some("Bearer fixture:admin@runs");
const MEMBER: Option<&str> = Some("Bearer fixture:member@runs");
const GUEST: Option<&str> = Some("Bearer fixture:guest@runs");
const FIXTURES: &[(&str, &[&str])] = &[
    ("admin@runs", &["admin"]),
    ("member@runs", &["member"]),
    ("guest@runs", &["viewer"]),
];

/// `lowerFlow`'s golden output: one perform step, `classify`.
const LOWERED: &str =
    include_str!("../../../tools/norn-ts/fixtures/vertical/route-message.ir.json");
const FLOW_ID: &str = "crm.route_message";
const TOOL: &str = "norn.classify.whatsapp-intent";

/// The registered built-ins, and the test's tool as if a built-in.
fn resolve(function: &str, version: u32) -> bool {
    norn_cell::builtin_registered(function, version) || (function == TOOL && version == 1)
}

fn cell() -> Cell {
    crate::hosted::flow_cell(FIXTURES, resolve).unwrap()
}

fn call(
    cell: &Cell,
    method: &str,
    path: &str,
    query: &str,
    auth: Option<&str>,
    body: &str,
) -> (u16, Value) {
    document(&cell.serve(request(method, path, query, auth, NOW, body)))
}

/// The flow with its one perform naming `function` (version 1), scoped to
/// this cell, and installed by signing the server's words for it.
fn install(cell: &Cell, function: &str) {
    let artifacts: Vec<Value> = serde_json::from_str(&LOWERED.replace(TOOL, function)).unwrap();
    let artifacts: Vec<Value> = artifacts
        .into_iter()
        .map(|mut artifact| {
            artifact["scope"] = json!({ "orgId": "org_demo", "environmentId": "analytics" });
            artifact
        })
        .collect();
    let mut body = json!({ "kind": "flow", "id": FLOW_ID, "payload": {
        "flow": { "id": FLOW_ID, "version": "1.0.0", "title": "Route a message",
            "steps": [{ "id": "classify", "label": "Classify the message" }] },
        "artifacts": artifacts } });
    let (_, admitted) = cell.post("/v1/definitions:admit", ADMIN, &body);
    body["signoff"] = json!({ "restatementSha256": admitted["restatementSha256"] });
    let (status, installed) = cell.post("/v1/definitions:install", ADMIN, &body);
    assert_eq!(status, 200, "{installed}");
}

fn start(cell: &Cell, auth: Option<&str>, flow: &str, run: &str) -> (u16, Value) {
    cell.post("/v1/runs", auth, &json!({ "flow": flow, "runId": run }))
}

/// RUN-START-ONCE: the start turn commits the run and its first step; an
/// exact retry, the read and the list return the same document.
#[test]
fn a_run_starts_once_and_reads_back_with_its_timeline() {
    crate::hosted::run_property(|command_id| {
        let cell = cell();
        install(&cell, "norn.decision");
        let (status, run) = start(&cell, MEMBER, FLOW_ID, command_id);
        assert_eq!(status, 201, "{run}");
        assert_eq!(run["id"], json!(command_id));
        assert_eq!(
            run["flow"],
            json!({ "id": FLOW_ID, "ruleId": "crm.route_message.flow.rule", "version": "1.0.0",
            "title": "Route a message" })
        );
        assert_eq!(run["objectType"], json!("crm.RouteMessageRun"));
        assert_eq!(run["generation"], json!(1));
        assert_eq!(run["state"], json!("awaiting_retry_classify_attempt_1"));
        assert_eq!(run["terminal"], json!(false));
        assert_eq!(
            run["steps"],
            json!([{ "id": "classify", "label": "Classify the message", "kind": "decide",
            "status": "waiting", "waitingOn": "decision", "startedAtMs": run["createdAtMs"],
            "endedAtMs": null, "receipts": [], "error": null }])
        );

        let (status, again) = start(&cell, MEMBER, FLOW_ID, command_id);
        assert_eq!((status, &again), (200, &run));
        assert_eq!(
            cell.get(&format!("/v1/runs/{command_id}"), "", MEMBER),
            (200, run.clone())
        );
        assert_eq!(
            cell.get(&format!("/v1/runs/{command_id}"), "", ADMIN),
            (200, run)
        );
    });
}

/// A tool step the cell does not execute waits on an executor.
#[test]
fn a_tool_step_waits_on_an_executor_and_is_not_an_error() {
    crate::hosted::run_property(|command_id| {
        let cell = cell();
        install(&cell, TOOL);
        let (status, run) = start(&cell, ADMIN, FLOW_ID, command_id);
        assert_eq!(status, 201, "{run}");
        let step = &run["steps"][0];
        assert_eq!(step["kind"], "perform");
        assert_eq!(step["status"], "waiting");
        assert_eq!(step["waitingOn"], "executor");
        assert_eq!(step["error"], Value::Null);
    });
}

/// RUN-START-REFUSE: only a declared starter in this scope starts a run,
/// every denial is the same document, and nothing commits.
#[test]
fn starts_are_decided_by_the_declared_starters_and_refuse_with_typed_codes() {
    crate::hosted::run_property(|command_id| {
        let cell = cell();
        install(&cell, "norn.decision");
        let (status, denied) = start(&cell, GUEST, FLOW_ID, command_id);
        assert_eq!(status, 403, "{denied}");
        assert_eq!(denied["code"], json!("authz.denied"));
        assert_eq!(
            start(&cell, None, FLOW_ID, command_id),
            (403, denied.clone())
        );
        let foreign = call(
            &cell,
            "POST",
            "/v1/runs",
            "orgId=org_other&environmentId=analytics",
            MEMBER,
            &json!({ "flow": FLOW_ID, "runId": command_id }).to_string(),
        );
        assert_eq!(foreign, (403, denied));

        let (status, unknown) = start(&cell, MEMBER, "crm.missing", command_id);
        assert_eq!(
            (status, &unknown["code"]),
            (404, &json!("run.flow_not_found"))
        );
        let (status, invalid) = start(&cell, MEMBER, FLOW_ID, "no spaces");
        assert_eq!((status, &invalid["code"]), (400, &json!("request.invalid")));
        let (status, extra) = cell.post(
            "/v1/runs",
            MEMBER,
            &json!({ "flow": FLOW_ID, "runId": command_id, "as": "admin" }),
        );
        assert_eq!((status, &extra["code"]), (400, &json!("request.invalid")));
        assert_eq!(
            cell.get(&format!("/v1/runs/{command_id}"), "", ADMIN).1["code"],
            json!("run.not_found")
        );
        let (status, method) = call(
            &cell,
            "DELETE",
            &format!("/v1/runs/{command_id}"),
            SCOPE,
            ADMIN,
            "",
        );
        assert_eq!(
            (status, &method["code"]),
            (405, &json!("route.method_not_allowed"))
        );
    });
}

/// RUN-CAN-START: a flow listing says, per caller, exactly what
/// `POST /v1/runs` then decides: the same host decision, never a second check.
#[test]
fn a_flow_listing_says_who_may_start_it() {
    let cell = cell();
    install(&cell, "norn.decision");
    for (auth, run) in [(ADMIN, "run-a"), (MEMBER, "run-m"), (GUEST, "run-g")] {
        let (status, page) = cell.get("/v1/definitions:list", "&kind=flow", auth);
        assert_eq!(status, 200, "{page}");
        let flow = &page["items"][0];
        assert_eq!(flow["id"], json!(FLOW_ID), "{page}");
        let can_start = flow["canStart"].as_bool().expect("a flow says canStart");
        let (status, started) = start(&cell, auth, FLOW_ID, run);
        crate::storage::assert_oracle!((auth, started), status == 201, can_start);
    }
    let (_, guest) = cell.get("/v1/definitions:list", "&kind=flow", GUEST);
    assert_eq!(guest["items"][0]["canStart"], json!(false));
    let (_, admin) = cell.get("/v1/definitions:list", "&kind=flow", ADMIN);
    assert_eq!(admin["items"][0]["canStart"], json!(true));
}

/// RUN-READ-GATED: a reader without Values on the Run type gets exactly the
/// absent run's refusal.
#[test]
fn an_unreadable_run_is_indistinguishable_from_an_absent_one() {
    crate::hosted::run_property(|command_id| {
        let cell = cell();
        install(&cell, "norn.decision");
        assert_eq!(start(&cell, MEMBER, FLOW_ID, command_id).0, 201);
        let (status, hidden) = cell.get(&format!("/v1/runs/{command_id}"), "", GUEST);
        assert_eq!((status, &hidden["code"]), (404, &json!("run.not_found")));
        assert_eq!(
            cell.get("/v1/runs/absent", "", GUEST),
            (404, hidden.clone())
        );
        assert_eq!(cell.get("/v1/runs/absent", "", MEMBER), (404, hidden));
        let (status, anonymous) = cell.get(&format!("/v1/runs/{command_id}"), "", None);
        assert_eq!((status, &anonymous["code"]), (403, &json!("authz.denied")));
    });
}
