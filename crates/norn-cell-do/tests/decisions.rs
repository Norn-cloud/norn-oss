//! DECISIONS-1 through the DO fetch dispatch: a run that asks a person waits
//! on an open decision; only a holder of the decision's declared roles sees
//! and decides it; the decision resolves once, moves the run in the same
//! commit, and replays for its own identical retry. Everyone else sees an
//! absent decision, and a reader of the run learns who resolved it first.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "route correspondence"
)]

use super::hosted::{ANALYTICS_SCOPE as SCOPE, AnalyticsCell as Cell, NOW, document, request};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::analytics::{self, DemoQuestions};
use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::FixturePrincipals;
use serde_json::{Value, json};

const ADMIN: Option<&str> = Some("Bearer fixture:admin@decide");
const OWNER: Option<&str> = Some("Bearer fixture:owner@decide");
const MEMBER: Option<&str> = Some("Bearer fixture:member@decide");
const FIXTURES: &[(&str, &[&str])] = &[
    ("admin@decide", &["admin"]),
    ("owner@decide", &["owner"]),
    ("member@decide", &["member"]),
];
const ROLES: [&str; 4] = ["viewer", "member", "admin", "owner"];
/// `lowerFlow`'s output for `tools/norn-ts/fixtures/flows/ask.builder.ts`.
const LOWERED: &str = include_str!("../../../tools/norn-ts/fixtures/flows/ask.ir.json");
const FLOW_ID: &str = "ops.approve_refund";

fn cell() -> Cell {
    cell_with(LOWERED)
}

fn cell_with(lowered: &str) -> Cell {
    let cell = crate::hosted::flow_cell(FIXTURES, norn_cell::builtin_registered).unwrap();
    install(&cell, lowered);
    cell
}

fn call(
    cell: &Cell,
    method: &str,
    path: &str,
    query: &str,
    auth: Option<&str>,
    body: &str,
    now: u64,
) -> (u16, Value) {
    document(&cell.serve(request(method, path, query, auth, now, body)))
}

fn install(cell: &Cell, lowered: &str) {
    let artifacts: Vec<Value> = serde_json::from_str::<Vec<Value>>(lowered)
        .unwrap()
        .into_iter()
        .map(|mut artifact| {
            artifact["scope"] = json!({ "orgId": "org_demo", "environmentId": "analytics" });
            artifact
        })
        .collect();
    let mut body = json!({ "kind": "flow", "id": FLOW_ID, "payload": {
        "flow": { "id": FLOW_ID, "version": "1.0.0", "title": "Approve a refund",
            "steps": [{ "id": "ask_review", "label": "Review the refund" }] },
        "artifacts": artifacts } });
    let (_, admitted) = cell.post("/v1/definitions:admit", ADMIN, &body);
    assert_eq!(admitted["admitted"], json!(true), "{admitted}");
    body["signoff"] = json!({ "restatementSha256": admitted["restatementSha256"] });
    let (status, installed) = cell.post("/v1/definitions:install", ADMIN, &body);
    assert_eq!(status, 200, "{installed}");
}

fn start(cell: &Cell, run: &str) -> Value {
    let (status, started) = cell.post(
        "/v1/runs",
        MEMBER,
        &json!({ "flow": FLOW_ID, "runId": run }),
    );
    assert_eq!(status, 201, "{started}");
    started
}

fn decide(cell: &Cell, id: &str, auth: Option<&str>, body: &Value, now: u64) -> (u16, Value) {
    call(
        cell,
        "POST",
        &format!("/v1/decisions/{id}:decide"),
        SCOPE,
        auth,
        &body.to_string(),
        now,
    )
}

/// DECIDE-ONCE: the decider sees the open decision, decides it once, and the
/// run moves on in the same commit; a retry replays, a second decider learns
/// who was first, and a non-decider sees nothing.
#[test]
fn a_decider_decides_once_and_the_run_moves_on() {
    crate::hosted::with_command_id(|command_id| {
        let cell = cell();
        let run = start(&cell, command_id);
        assert_eq!(run["state"], json!("awaiting_perform_ask_review"));
        assert_eq!(run["steps"][0]["waitingOn"], json!("decision"));
        assert_eq!(run["decision"], Value::Null);

        let (status, page) = cell.get("/v1/decisions", "&state=pending", ADMIN);
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["total"], json!(1));
        let decision = &page["items"][0];
        let id = decision["id"].as_str().unwrap().to_owned();
        assert!(id.starts_with("dec_"), "{id}");
        assert_eq!(decision["question"], json!("Refund order 1042 in full?"));
        assert_eq!(decision["risk"], json!("high"));
        assert_eq!(decision["agentPick"], json!("approve"));
        assert_eq!(
            decision["step"],
            json!({ "id": "ask_review", "label": "Review the refund" })
        );
        assert_eq!(decision["run"]["id"], json!(command_id));
        assert_eq!(decision["flow"]["title"], json!("Approve a refund"));
        assert_eq!(
            decision["expiresAtMs"].as_u64().unwrap() - decision["requestedAtMs"].as_u64().unwrap(),
            86_400_000
        );
        assert_eq!(
            decision["options"][0]["effect"],
            json!({ "action": "ops.refund.approve" })
        );
        let (_, read) = cell.get(&format!("/v1/runs/{command_id}"), "", ADMIN);
        assert_eq!(
            read["decision"],
            json!({ "id": id, "expiresAtMs": decision["expiresAtMs"] })
        );

        assert_eq!(
            cell.get("/v1/decisions", "&state=pending&limit=0", MEMBER)
                .1,
            json!({ "items": [], "total": 0, "nextCursor": null, "serverNowMs": page["serverNowMs"] })
        );
        let answer =
            json!({ "choice": "approve", "note": "Within policy", "idempotencyKey": "k-1" });
        let (status, absent) = decide(&cell, &id, MEMBER, &answer, NOW);
        assert_eq!(
            (status, &absent["code"]),
            (404, &json!("decision.not_found"))
        );
        assert_eq!(
            decide(&cell, "dec_missing", ADMIN, &answer, NOW),
            (404, absent)
        );

        let (status, decided) = decide(&cell, &id, ADMIN, &answer, NOW);
        assert_eq!(status, 200, "{decided}");
        assert_eq!(decided["outcome"], json!("decided"));
        assert_eq!(decided["decision"]["choice"], json!("approve"));
        assert_eq!(decided["decision"]["decidedBy"], json!("you"));
        assert_eq!(
            decided["run"],
            json!({ "id": command_id, "state": "completed" })
        );

        let (status, replayed) = decide(&cell, &id, ADMIN, &answer, NOW);
        assert_eq!(status, 200, "{replayed}");
        assert_eq!(replayed["outcome"], json!("replayed"));
        assert_eq!(replayed["receipt"], decided["receipt"]);
        let other = json!({ "choice": "reject", "idempotencyKey": "k-1" });
        let (status, conflict) = decide(&cell, &id, ADMIN, &other, NOW);
        assert_eq!(
            (status, &conflict["code"]),
            (409, &json!("decision.idempotency_conflict"))
        );

        let (status, resolved) = decide(&cell, &id, OWNER, &other, NOW);
        assert_eq!(status, 409, "{resolved}");
        assert_eq!(resolved["code"], json!("decision.resolved"));
        assert_eq!(resolved["resolution"]["resolution"], json!("decided"));
        assert_eq!(resolved["resolution"]["by"], json!("another decider"));
        assert_eq!(resolved["resolution"]["choice"], json!("approve"));

        let (_, done) = cell.get(&format!("/v1/runs/{command_id}"), "", MEMBER);
        assert_eq!(done["terminal"], json!(true));
        assert_eq!(done["decision"], Value::Null);
        let kinds: Vec<&str> = done["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["decide", "succeed"], "{done}");
        assert_eq!(
            cell.get("/v1/decisions", "&state=pending", ADMIN).1["total"],
            json!(0)
        );
    });
}

/// Choice and note refusals point at the field; nothing is recorded.
#[test]
fn a_bad_choice_or_note_is_refused_and_records_nothing() {
    crate::hosted::with_command_id(|command_id| {
        let cell = cell();
        start(&cell, command_id);
        let (_, page) = cell.get("/v1/decisions", "&state=pending", ADMIN);
        let id = page["items"][0]["id"].as_str().unwrap().to_owned();
        let (status, unknown) = decide(
            &cell,
            &id,
            ADMIN,
            &json!({ "choice": "maybe", "idempotencyKey": "k" }),
            NOW,
        );
        assert_eq!(
            (status, &unknown["code"]),
            (422, &json!("decision.unknown_choice"))
        );
        assert_eq!(
            unknown["diagnostics"][0]["span"]["pointer"],
            json!("/choice")
        );
        let long = "x".repeat(501);
        let (status, note) = decide(
            &cell,
            &id,
            ADMIN,
            &json!({ "choice": "approve", "note": long, "idempotencyKey": "k" }),
            NOW,
        );
        assert_eq!(
            (status, &note["code"]),
            (422, &json!("decision.note_too_long"))
        );
        assert_eq!(
            cell.get("/v1/decisions", "&state=pending", ADMIN).1["total"],
            json!(1)
        );
    });
}

/// a decision refused by a decider law carries its structured `reason`
/// for a role with refusal-detail disclosure (`admin`) and redacts it for a
/// role without (`member`), while stamping `decidedAt` from the host clock.
#[test]
fn decision_law_refusal_discloses_reason_by_policy_and_stamps_decided_at() {
    crate::hosted::with_command_id(|command_id| {
        let patched = LOWERED.replace(
            "decider: {roles: ['admin', 'owner']}",
            "decider: {roles: ['admin', 'member', 'owner'], law: 'ops.refund.finance_limit'}",
        );
        assert_ne!(patched, LOWERED, "fixture did not match decider roles");
        let cell = cell_with(&patched);

        start(&cell, command_id);
        let (_, page) = cell.get("/v1/decisions", "&state=pending", ADMIN);
        let id = page["items"][0]["id"].as_str().unwrap().to_owned();

        let answer = json!({ "choice": "approve", "idempotencyKey": "k-law-1" });
        let (status, admin_refusal) = decide(&cell, &id, ADMIN, &answer, NOW);
        assert_eq!(status, 403, "{admin_refusal}");
        assert_eq!(admin_refusal["code"], json!("decision.law_not_satisfied"));
        assert_eq!(admin_refusal["decidedAt"], json!("2027-01-15T08:00:00Z"));
        assert_eq!(
            admin_refusal["reason"]["law"],
            json!("ops.refund.finance_limit")
        );
        assert_eq!(
            admin_refusal["reason"]["subject"],
            json!(format!("decision/{id}"))
        );
        assert_eq!(admin_refusal["reason"]["values"], json!({}));

        let (status, member_refusal) = decide(&cell, &id, MEMBER, &answer, NOW);
        assert_eq!(status, 403, "{member_refusal}");
        assert_eq!(member_refusal["code"], json!("decision.law_not_satisfied"));
        assert_eq!(member_refusal["decidedAt"], json!("2027-01-15T08:00:00Z"));
        assert_eq!(member_refusal["reason"], Value::Null);
        assert_eq!(
            member_refusal["explanation"],
            json!(norn_api::refusal::Refusal::UNPROVEN_DETAIL)
        );
    });
}

/// Authorizer wrapper that overrides `disclose_refusal_detail` to grant ONLY
/// one named action id, delegating every other check to `ReadPolicy`.
struct OnlyDiscloseAction {
    inner: ReadPolicy,
    allowed_action: &'static str,
}

impl norn_api::authz::Authorizer for OnlyDiscloseAction {
    fn authorize(
        &self,
        request: &norn_api::authz::AccessRequest<'_>,
    ) -> Result<(), norn_api::refusal::Refusal> {
        self.inner.authorize(request)
    }
    fn read(
        &self,
        request: &norn_api::authz::ReadRequest<'_>,
    ) -> Result<(), norn_api::refusal::Refusal> {
        self.inner.read(request)
    }
    fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        self.inner.verified_principal(actor)
    }
    fn action(
        &self,
        request: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.inner.action(request)
    }
    fn action_read(
        &self,
        request: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.inner.action_read(request)
    }
    fn action_read_type(
        &self,
        request: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.inner.action_read_type(request)
    }
    fn admits_model(
        &self,
        object_types: &[norn_ir::ObjectTypeDef],
    ) -> Result<(), norn_api::refusal::Refusal> {
        self.inner.admits_model(object_types)
    }
    fn disclose_refusal_detail(&self, request: &norn_api::authz::RefusalDetailRequest<'_>) -> bool {
        request.action_id == self.allowed_action
    }
}

/// DIAG-DISCLOSE-1: a flow decision's `decision.law_not_satisfied` refusal binds
/// solely to `norn.decision.decide`, never to the chosen option's `effect.action`.
#[test]
fn flow_decision_refusal_disclosure_binds_solely_to_decision_action() {
    crate::hosted::with_command_id(|command_id| {
        let scope = analytics::analytics_scope();
        let opened = analytics::provision(NativeEngine::open_in_memory().unwrap(), &scope).unwrap();
        let policy =
            ReadPolicy::compile(opened.store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
        let principals = FixturePrincipals::new(FIXTURES, policy.caller());
        let host = DevHost::from_store(opened.store, scope.clone(), |command| {
            command.payload.clone()
        })
        .unwrap()
        .with_authorizer(OnlyDiscloseAction {
            inner: policy,
            allowed_action: "ops.refund.approve",
        });
        let questions = DemoQuestions::new(opened.plan, scope)
            .with_handle_key(&[5; 32])
            .with_metrics(opened.definitions, opened.catalog);
        let cell = Cell {
            host,
            questions,
            principals,
            kinds: DefinitionKinds::default()
                .with_roles(ROLES)
                .with_restater(norn_api::definition_routes::checker_restatement)
                .with_builtins(norn_cell::builtin_registered),
        };
        let patched = LOWERED.replace(
            "decider: {roles: ['admin', 'owner']}",
            "decider: {roles: ['admin', 'owner'], law: 'ops.refund.finance_limit'}",
        );
        install(&cell, &patched);

        start(&cell, command_id);
        let (_, page) = cell.get("/v1/decisions", "&state=pending", ADMIN);
        let id = page["items"][0]["id"].as_str().unwrap().to_owned();
        let answer = json!({ "choice": "approve", "idempotencyKey": "k-law-2" });
        let (status, refused) = decide(&cell, &id, ADMIN, &answer, NOW);
        assert_eq!(status, 403, "{refused}");
        assert_eq!(refused["code"], json!("decision.law_not_satisfied"));
        assert_eq!(refused["reason"], Value::Null);
        assert_eq!(
            refused["explanation"],
            json!(norn_api::refusal::Refusal::UNPROVEN_DETAIL)
        );
    });
}

/// Flow result-turn kernel refusals (such as exceeding `EnvelopeLimits::V1`)
/// preserve the route's HTTP 422 `invalid` contract (never changing to 429
/// `limit`) and disclose no flow run operands even when the decider holds
/// refusal-detail disclosure authority.
#[test]
fn flow_result_turn_refusal_preserves_422_and_discloses_no_operands() {
    crate::hosted::with_command_id(|command_id| {
        let excess_facts = "map([1..40], {op: 'set', objectType: 'ops.ApproveRefundRun', key: slice.run.run_id, property: 'slots', value: {result: {outcome: 'approved'}}})";
        let target = "[{op: 'set', objectType: 'ops.ApproveRefundRun', key: slice.run.run_id, property: 'slots', value: {result: {outcome: 'approved'}}}, {op: 'transition', objectType: 'ops.ApproveRefundRun', key: slice.run.run_id, lifecycle: 'status', transition: 'to_completed'}]";
        let patched = LOWERED.replace(target, excess_facts);
        assert_ne!(patched, LOWERED, "fixture did not match result turn facts");
        let cell = cell_with(&patched);

        start(&cell, command_id);
        let (_, page) = cell.get("/v1/decisions", "&state=pending", ADMIN);
        let id = page["items"][0]["id"].as_str().unwrap().to_owned();
        let answer = json!({ "choice": "approve", "idempotencyKey": "k-limit-1" });
        let (status, refused) = decide(&cell, &id, ADMIN, &answer, NOW);
        assert_eq!(status, 422, "{refused}");
        assert_eq!(refused["category"], json!("invalid"));
        assert_eq!(refused["reason"], Value::Null);
    });
}
