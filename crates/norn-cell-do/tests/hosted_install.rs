//! HOST-INSTALL-1: a running tenant cell takes a pack through
//! `POST /v1/cell/definitions:plan` and `:apply`, on the same [`Tenant`] the
//! Durable Object binding drives.
//!
//! End to end on a provisioned cell, with the batches fixture pack: a broken
//! pack is refused with the checker's diagnostic and changes nothing;
//! a member may not apply; the owner's plan names the new type; an admin's
//! apply installs it as the next revision with a receipt; a batch that loses
//! mass is refused and a correct one accepted; a restart reopens the cell at
//! the applied revision; and a law change the stored batches break is held back
//! with findings naming them.
//!
//! These pin decisions of the server's permission and admission system that
//! no existing property covers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::arithmetic_side_effects,
    reason = "hosted install correspondence"
)]

use crate::hosted::request as http_request;
use crate::hosted::{NOW, PROD_SCOPE as QUERY, bearer, file_tenant, json_of, prod_scope as scope};
use std::path::Path;

use norn_api::cell_definitions::{APPLY_PATH, PLAN_PATH};
use norn_api::provision::PROVISION_PATH;
use norn_cell::engine::NativeEngine;
use norn_cell_do::principal::TokenPrincipals;
use norn_cell_do::server::Response;
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

const HANDLE_KEY: [u8; 32] = [7; 32];
const BATCH: &str = "lab.Batch";
const RECORD: &str = "lab.batch.record";
const RECORDED: &str =
    include_str!("../../../fixtures/demo/explorer/three-systems.definitions.json");
const BATCHES: [&str; 4] = [
    include_str!("../../../fixtures/packs/batches/artifacts/lab.Batch.entity.json"),
    include_str!("../../../fixtures/packs/batches/artifacts/lab.batch.access.policy.json"),
    include_str!("../../../fixtures/packs/batches/artifacts/lab.batch.mass_conserved.law.json"),
    include_str!("../../../fixtures/packs/batches/artifacts/lab.batch.record.action.json"),
];

fn token(org: &str, role: &str) -> String {
    bearer("user", org, role, &format!("{role}-of-{org}"), true)
}

fn user(role: &str) -> String {
    token("org_a", role)
}

/// The three-systems tenant set: the canon the batches pack specializes.
fn tenant_set() -> Vec<Value> {
    let artifacts: Vec<Value> = serde_json::from_str(RECORDED).unwrap();
    artifacts
        .into_iter()
        .filter(|artifact| {
            !norn_api::kernel_set::is_reserved(artifact["artifactId"].as_str().unwrap())
        })
        .collect()
}

/// The batches pack as the registry carries it: its action callable on a
/// tenant cell through the pack's own access policy.
fn batches_pack() -> Vec<Value> {
    BATCHES
        .iter()
        .map(|text| serde_json::from_str(text).unwrap())
        .collect()
}

/// The pack with its law's predicate replaced by `expression`.
fn with_law(expression: &str) -> Vec<Value> {
    let mut artifacts = batches_pack();
    artifacts[2]["payload"]["response"]["expression"] = json!(expression);
    artifacts
}

struct Cell {
    tenant: Tenant<NativeEngine>,
    tokens: TokenPrincipals,
}

impl Cell {
    fn opened(path: &Path) -> Self {
        let (tenant, tokens) = file_tenant(path, &scope(), Some(&HANDLE_KEY)).unwrap();
        Self { tenant, tokens }
    }

    fn call(&mut self, method: &str, path: &str, auth: Option<&str>, body: &str) -> Response {
        self.tenant.handle(
            &self.tokens,
            &http_request(method, path, QUERY, auth, NOW, body),
        )
    }

    fn change(
        &mut self,
        path: &str,
        role: Option<&str>,
        artifacts: &[Value],
        expected: Option<u64>,
    ) -> Response {
        let mut body = json!({ "artifacts": artifacts });
        if let Some(version) = expected {
            body["expectedVersion"] = json!(version);
        }
        let auth = role.map(user);
        self.call("POST", path, auth.as_deref(), &body.to_string())
    }

    fn version(&mut self) -> u64 {
        let read = self.call("GET", "/v1/definitions", Some(&user("admin")), "");
        assert_eq!(read.status, 200, "{}", read.body);
        json_of(&read)["version"].as_u64().unwrap()
    }

    fn batch(&mut self, id: &str, input: &str, output: &str, loss: &str) -> Response {
        let body = json!({ "input": { "id": id, "material": "copper", "input_g": input,
            "output_g": output, "loss_g": loss, "loss_reason": null },
            "idempotencyKey": id });
        self.call(
            "POST",
            &format!("/v1/actions/{RECORD}"),
            Some(&user("member")),
            &body.to_string(),
        )
    }

    fn batches(&mut self) -> Response {
        self.call(
            "GET",
            &format!("/v1/objects/{BATCH}"),
            Some(&user("admin")),
            "",
        )
    }
}

fn provisioned(path: &Path) -> Cell {
    let mut cell = Cell::opened(path);
    let body = crate::hosted::submission(&tenant_set()).unwrap();
    let response = cell.call(
        "POST",
        PROVISION_PATH,
        Some(&user("owner")),
        &body.to_string(),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    cell
}

impl Cell {
    fn change_with(&mut self, path: &str, approvals: &[Value], expected: Option<u64>) -> Response {
        let mut body = json!({ "artifacts": batches_pack(), "approvals": approvals });
        if let Some(version) = expected {
            body["expectedVersion"] = json!(version);
        }
        let auth = user("owner");
        self.call("POST", path, Some(&auth), &body.to_string())
    }
}

impl Cell {
    /// One MCP `tools/call` (or `tools/list`, with `name` empty) as `role`.
    fn mcp(&mut self, role: &str, name: &str, arguments: &Value) -> Value {
        let message = if name.is_empty() {
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"limit": 100}})
        } else {
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
        };
        let response = self.call("POST", "/v1/mcp", Some(&user(role)), &message.to_string());
        assert_eq!(response.status, 200, "{}", response.body);
        json_of(&response)["result"].clone()
    }
}

#[test]
fn an_agent_plans_and_applies_a_pack_through_mcp() {
    crate::hosted::assert_hegel(5, |case| {
        let directory = tempfile::tempdir().unwrap();
        let mut cell = provisioned(&directory.path().join("cell.sqlite"));
        let base = cell.version();
        let plan = "norn_plan_definitions";
        let apply = "norn_apply_definitions";
        let listed = cell.mcp("member", "", &json!({}));
        assert!(!listed.to_string().contains(plan), "{listed}");
        let pack = json!({"artifacts": batches_pack()});
        let planned = cell.mcp("owner", plan, &pack);
        assert_eq!(planned["isError"], false, "{planned}");
        let route = json_of(&cell.change(PLAN_PATH, Some("owner"), &batches_pack(), None));
        assert_eq!(planned["structuredContent"], route);
        assert_eq!(planned["structuredContent"]["baseVersion"], json!(base));
        let args = json!({"artifacts": batches_pack(), "expectedVersion": base});
        let denied = cell.mcp("member", apply, &args);
        assert!(denied.is_null(), "{denied}");
        let bad = with_law("self.input_g == self.output_g + self.loss_kg");
        let broken = cell.mcp("owner", plan, &json!({"artifacts": bad}));
        assert_eq!(
            broken["structuredContent"]["code"], "defs.refused",
            "{broken}"
        );
        let stale = cell.mcp("owner", apply, &pack);
        assert_eq!(
            stale["isError"], true,
            "expectedVersion is required: {stale}"
        );
        let applied = cell.mcp("owner", apply, &args);
        assert_eq!(applied["isError"], false, "{applied}");
        assert_eq!(
            applied["structuredContent"]["outcome"], "installed",
            "{applied}"
        );
        assert!(cell.version() > base);
        let after = cell.mcp("admin", "", &json!({}));
        let tools = after["tools"].as_array().unwrap();
        assert!(
            tools
                .iter()
                .any(|tool| tool["_meta"]["norn/actionId"] == RECORD)
        );
        let output = case
            .draw(norn_testkit::hegel::generators::integers::<u8>())
            .max(1);
        let input = u16::from(output).saturating_add(1);
        for loss in 0..=2 {
            let batch = json!({"action": RECORD, "input":{"id":format!("batch-{loss}"),"material":"copper",
          "input_g":format!("{input}.000"),"output_g":format!("{output}.000"),"loss_g":format!("{loss}.000"),"loss_reason":"spill"}});
            let result = cell.mcp("member", "norn_call_action", &batch);
            if loss == 1 {
                assert_eq!(
                    result["structuredContent"]["outcome"], "committed",
                    "{result}"
                );
            } else {
                assert_eq!(
                    result["structuredContent"]["code"], "core.laws.violated",
                    "{result}"
                );
            }
        }
        let erase = json!({"action": "lab.batch.erase", "input": {}});
        let unknown = cell.mcp("member", "norn_call_action", &erase);
        assert_eq!(unknown["isError"], true, "{unknown}");
    });
}

#[path = "support/review_pack.rs"]
mod review_pack;
use review_pack::{APPROVE, DOCUMENT, admin_role, approve_action, review_base};

/// The approval decision at `version`: with principal inputs it writes
/// `confirmed = principal.isAdmin`; without, it declares and reads nothing
/// about the principal and writes `confirmed = false`.
fn approval_rule(version: &str, principal_inputs: bool) -> Value {
    let empty = json!({ "type": "array", "items": { "type": "object",
        "additionalProperties": false, "properties": {} } });
    let event = json!({ "type": "object", "additionalProperties": false,
        "required": ["input", "actor", "operationId"],
        "properties": { "actor": { "type": "string" }, "operationId": { "type": "string" },
            "input": { "type": "object", "additionalProperties": false, "required": ["id"],
                "properties": { "id": { "type": "string" } } } } });
    let value = if principal_inputs {
        "principal.isAdmin"
    } else {
        "false"
    };
    let mut payload = json!({ "ruleVersion": "2.0", "ruleId": "review.approval.decide",
        "contract": "decide", "scopeRequired": ["orgId", "environmentId"],
        "inputSchema": { "type": "object", "additionalProperties": false,
            "required": ["slice", "event"],
            "properties": { "event": event,
                "slice": { "type": "object", "additionalProperties": false, "properties": {} } } },
        "outputSchema": { "type": "object", "additionalProperties": false,
            "required": ["facts", "commands", "timers"],
            "properties": { "commands": empty, "timers": empty,
                "facts": { "type": "array", "items": { "type": "object",
                    "additionalProperties": false,
                    "required": ["op", "objectType", "key", "property", "value"],
                    "properties": { "op": { "type": "string", "enum": ["set"] },
                        "objectType": { "type": "string", "enum": [DOCUMENT] },
                        "key": { "type": "string" },
                        "property": { "type": "string", "enum": ["confirmed"] },
                        "value": { "type": "boolean" } } } } } },
        "graph": { "contentType": "application/vnd.gorules.decision",
            "nodes": [
                { "id": "in", "type": "inputNode", "name": "input" },
                { "id": "decision", "type": "decisionTableNode", "name": "decision", "content": {
                    "hitPolicy": "first",
                    "inputs": [{ "id": "condition", "name": "condition", "type": "expression" }],
                    "outputs": [
                        { "field": "facts", "id": "out_facts", "name": "facts" },
                        { "field": "commands", "id": "out_commands", "name": "commands" },
                        { "field": "timers", "id": "out_timers", "name": "timers" }],
                    "rules": [{ "_id": "row_0", "condition": "",
                        "out_facts": format!("[{{op: 'set', objectType: 'review.Document', key: event.input.id, property: 'confirmed', value: {value}}}]"),
                        "out_commands": "[]", "out_timers": "[]" }] } },
                { "id": "out", "type": "outputNode", "name": "output" }],
            "edges": [
                { "id": "edge_0", "sourceId": "in", "targetId": "decision", "type": "edge" },
                { "id": "edge_1", "sourceId": "decision", "targetId": "out", "type": "edge" }] } });
    if principal_inputs {
        payload["principalInputs"] = json!([{ "name": "isAdmin",
            "kind": { "holdsRole": { "role": "admin", "at": "resource" } } }]);
        payload["inputSchema"]["required"] = json!(["slice", "event", "principal"]);
        payload["inputSchema"]["properties"]["principal"] = json!({ "type": "object",
            "additionalProperties": false, "required": ["isAdmin"],
            "properties": { "isAdmin": { "type": "boolean" } } });
    }
    review_pack::review_artifact(
        "rule",
        "review.approval.decide.rule",
        version,
        &json!([]),
        &payload,
    )
}

impl Cell {
    fn applied(&mut self, artifacts: &[Value], expected: u64) {
        let applied = self.change(APPLY_PATH, Some("owner"), artifacts, Some(expected));
        assert_eq!(applied.status, 200, "{}", applied.body);
        assert_eq!(self.version(), expected + 1);
    }

    fn act(&mut self, action: &str, role: &str, input: &Value, key: &str) -> Response {
        let body = json!({ "input": input, "idempotencyKey": key });
        let path = format!("/v1/actions/{action}");
        self.call("POST", &path, Some(&user(role)), &body.to_string())
    }

    /// Record document `id`, then approve it as `role` under `key`.
    fn approve(&mut self, id: &str, role: &str, key: &str) -> Value {
        let recorded = self.act(
            "review.document.record",
            "member",
            &json!({ "id": id, "owner": "user:member-of-org_a" }),
            &format!("record-{id}"),
        );
        assert_eq!(recorded.status, 200, "{}", recorded.body);
        let approved = self.act(APPROVE, role, &json!({ "id": id }), key);
        assert_eq!(approved.status, 200, "{}", approved.body);
        json_of(&approved)
    }

    /// The stored record of `object_type` whose identity or key ends in `id`.
    fn stored(&mut self, object_type: &str, id: &str) -> Value {
        let path = format!("/v1/objects/{object_type}");
        let page = self.call("GET", &path, Some(&user("admin")), "");
        assert_eq!(page.status, 200, "{}", page.body);
        json_of(&page)["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["id"].as_str().is_some_and(|key| key.ends_with(id)))
            .expect("the stored record")
            .clone()
    }
}

impl Cell {
    /// The review pack whose approval pins the decision that reads
    /// `principal.isAdmin`, installed with `approvals`, and document `r1`
    /// recorded.
    fn ruled(&mut self, approvals: &[Value]) {
        let base = self.version();
        let mut pack = review_base(&admin_role());
        pack.extend([
            approval_rule("0.1.0", true),
            approve_action("0.2.0", Some("0.1.0")),
        ]);
        let owner = user("owner");
        let mut approvals = approvals.to_vec();
        let planned = json!({ "artifacts": pack, "approvals": approvals });
        let planned = self.call("POST", PLAN_PATH, Some(&owner), &planned.to_string());
        assert_eq!(planned.status, 200, "{}", planned.body);
        for (index, approval) in approvals.iter_mut().enumerate() {
            let sha = json_of(&planned)["approvals"][index]["restatementSha256"].clone();
            approval["signoff"] = json!({ "restatementSha256": sha });
        }
        let body = json!({ "artifacts": pack, "approvals": approvals, "expectedVersion": base });
        let applied = self.call("POST", APPLY_PATH, Some(&owner), &body.to_string());
        assert_eq!(applied.status, 200, "{}", applied.body);
        let recorded = self.act(
            "review.document.record",
            "member",
            &json!({ "id": "r1", "owner": "user:member-of-org_a" }),
            "record-r1",
        );
        assert_eq!(recorded.status, 200, "{}", recorded.body);
    }

    /// The owner approves decision `id`.
    fn decided(&mut self, id: &str) -> Value {
        let decided = self.call(
            "POST",
            &format!("/v1/decisions/{id}:decide"),
            Some(&user("owner")),
            &json!({ "choice": "approve", "idempotencyKey": "owner-1" }).to_string(),
        );
        assert_eq!(decided.status, 200, "{}", decided.body);
        json_of(&decided)
    }

    /// Whether any stored call record of `action` keeps principal inputs.
    fn recorded_principal_inputs(&mut self, action: &str) -> Vec<Value> {
        let path = format!("/v1/objects/{}", norn_kernel::ACTION_CALL_TYPE);
        let page = self.call("GET", &path, Some(&user("admin")), "");
        assert_eq!(page.status, 200, "{}", page.body);
        json_of(&page)["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|record| record["values"]["actionId"] == action)
            .filter_map(|record| record["values"].get("principalInputs").cloned())
            .collect()
    }
}
