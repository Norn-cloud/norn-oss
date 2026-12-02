//! a hosted cell (the dispatch the Durable Object and Rivet hosts
//! serve, and that MCP tool calls and Rivet live subscriptions re-enter as
//! the same caller) enforces the declared `norn.read` rules of its active
//! definitions on every read path, with a denied collection an opaque 403, a
//! denied row absent, and no count revealing a hidden row.
//!
//! The synthetic `hr.CashTillShift` cell: a store manager reads every shift,
//! a cashier only the shift they counted; a member, a viewer, an admin and an
//! owner read nothing of it.

use std::error::Error;
use std::path::Path;

use norn_api::cell_definitions::APPLY_PATH;
use norn_api::provision::PROVISION_PATH;
use norn_api::scope::CellScope;
use norn_cell::StoreOptions;
use norn_cell::engine::NativeEngine;
use norn_cell_do::base;
use norn_cell_do::mcp::MCP_PATH;
use norn_cell_do::policy::DEMO_GRANTS;
use norn_cell_do::principal::FixturePrincipals;
use norn_cell_do::server::{Request, Response};
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const TILL: &str = "hr.CashTillShift";
const QUERY: &str = "orgId=org_a&environmentId=prod";
const HANDLE_KEY: [u8; 32] = [7; 32];
/// The other cashier's shift amount: no reader but the manager may see it.
const HIDDEN: &str = "98765";

const FIXTURES: &[(&str, &[&str])] = &[
    ("owner@demo", &["owner"]),
    ("admin@demo", &["admin"]),
    ("manager@demo", &["member", "store_manager"]),
    ("cashier@demo", &["member", "cashier"]),
    ("member@demo", &["member"]),
    ("viewer@demo", &["viewer"]),
];

/// The callers the declared rules give nothing of the till.
const OUTSIDERS: [&str; 4] = ["member@demo", "viewer@demo", "admin@demo", "owner@demo"];

fn scope() -> CellScope {
    CellScope {
        org_id: "org_a".into(),
        environment_id: "prod".into(),
    }
}

fn scope_json() -> Value {
    json!({ "orgId": "org_a", "environmentId": "prod" })
}

fn provenance() -> Value {
    json!({ "source": "authoring_sdk", "sourcePath": "tests/declared_reads.rs" })
}

fn artifacts() -> Vec<Value> {
    let entity = json!({
        "artifactId": "hr.CashTillShift.entity", "dependencies": [], "irVersion": "0.1",
        "kind": "entity", "lifecycle": "active", "name": "Cash till shift", "namespace": "hr",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": TILL,
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "properties": [
                    { "id": "id", "type": { "kind": "text" } },
                    { "id": "cashier_id", "type": { "kind": "text" } },
                    { "id": "expected", "type": { "kind": "integer" } }
                ]
            }
        },
        "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"
    });
    let scope_dims = json!({ "dimensions": ["org", "environment"] });
    let policy = json!({
        "artifactId": "hr.till.access.policy", "dependencies": [], "irVersion": "0.1",
        "kind": "policy", "lifecycle": "active", "name": "till access", "namespace": "hr",
        "payload": {
            "accessVersion": "0.1", "policyId": "hr.till.access",
            "rules": [
                { "ruleId": "record", "actions": ["hr.till.record"], "resourceType": TILL,
                  "scope": scope_dims, "allOf": [{ "role": { "anyOf": ["store_manager"] } }] },
                { "ruleId": "manager", "actions": ["norn.read"], "resourceType": TILL,
                  "scope": scope_dims, "allOf": [{ "role": { "anyOf": ["store_manager"] } }] },
                { "ruleId": "own_shift", "actions": ["norn.read"], "resourceType": TILL,
                  "scope": scope_dims, "allOf": [
                      { "role": { "anyOf": ["cashier"] } },
                      { "resource": { "name": "cashier_id", "op": "eq",
                                      "value": { "principalAttribute": "id" } } }
                  ] }
            ]
        },
        "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"
    });
    let record = json!({
        "artifactId": "hr.till.record.action",
        "dependencies": [{ "artifactId": "hr.CashTillShift.entity", "kind": "entity", "required": true, "version": "1.0.0" }],
        "irVersion": "0.1", "kind": "action", "lifecycle": "active",
        "name": "Record till shift", "namespace": "hr",
        "payload": {
            "actionId": "hr.till.record", "title": "Record till shift",
            "access": { "artifactId": "hr.till.access.policy", "version": "1.0.0" },
            "idempotent": true, "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object", "additionalProperties": false,
                "required": ["id", "cashier_id", "expected"],
                "properties": {
                    "id": { "type": "string" },
                    "cashier_id": { "type": "string" },
                    "expected": { "type": "integer" }
                }
            },
            "outputSchema": { "type": "object", "additionalProperties": false, "required": ["id"], "properties": { "id": { "type": "string" } } },
            "writes": [{ "entityKind": TILL, "change": "created" }],
            "effectProgram": {
                "kind": "upsert_input_object", "objectKind": TILL,
                "objectIdField": "id", "entityArtifactId": "hr.CashTillShift.entity",
                "entityArtifactVersion": "1.0.0", "writeMode": { "kind": "create_only" }
            }
        },
        "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"
    });
    vec![entity, policy, record]
}

struct Cell {
    tenant: Tenant<NativeEngine>,
    principals: FixturePrincipals,
}

impl Cell {
    fn call(&mut self, method: &str, path: &str, query: &str, who: &str, body: &str) -> Response {
        let authorization = format!("Bearer fixture:{who}");
        self.tenant.handle(
            &self.principals,
            &Request {
                method,
                path,
                query,
                authorization: Some(&authorization),
                now: 1_800_000_000,
                body,
            },
        )
    }

    fn get(&mut self, path: &str, who: &str) -> (u16, String) {
        let response = self.call("GET", path, QUERY, who, "");
        (response.status, response.body)
    }

    fn post(&mut self, path: &str, who: &str, body: &Value) -> (u16, String) {
        let response = self.call("POST", path, QUERY, who, &body.to_string());
        (response.status, response.body)
    }
}

fn provisioned(path: &Path) -> TestResult<Cell> {
    let file = path.to_owned();
    let tenant = Tenant::open(
        scope(),
        &DEMO_GRANTS,
        Box::new(move || {
            NativeEngine::open(&file, StoreOptions::default()).map_err(|error| error.to_string())
        }),
        Some(&HANDLE_KEY),
    )?;
    let principals = FixturePrincipals::new(FIXTURES, tenant.caller());
    let mut cell = Cell { tenant, principals };
    let body = json!({ "baseSha256": base::trusted_base()?.sha256(), "artifacts": artifacts() });
    let (status, answer) = cell.post(PROVISION_PATH, "owner@demo", &body);
    assert_eq!(status, 200, "provision: {answer}");
    for (id, cashier, expected) in [
        ("shift-own", "cashier@demo", 12_345),
        ("shift-other", "other-cashier@demo", 98_765),
    ] {
        let (status, answer) = cell.post(
            "/v1/actions/hr.till.record",
            "manager@demo",
            &json!({
                "input": { "id": id, "cashier_id": cashier, "expected": expected },
                "idempotencyKey": format!("record-{id}")
            }),
        );
        assert_eq!(status, 200, "record {id}: {answer}");
    }
    Ok(cell)
}

/// #3: an install leaves the read rules of the request that made it;
/// due work (a timer-woken question) refreshes them before it runs, so it
/// never reads under the replaced rules.
#[test]
fn due_work_runs_under_the_current_read_rules() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = provisioned(&dir.path().join("till.sqlite"))?;
    let (status, body) = cell.get("/v1/definitions", "manager@demo");
    assert_eq!(status, 200, "{body}");
    let version = serde_json::from_str::<Value>(&body)?["version"]
        .as_u64()
        .ok_or("no definitions version")?;
    assert_eq!(cell.tenant.declared_reads_version(), Some(version));
    let mut narrowed = artifacts();
    if let Some(rules) = narrowed
        .get_mut(1)
        .and_then(|policy| policy.pointer_mut("/payload/rules"))
        .and_then(Value::as_array_mut)
    {
        rules.retain(|rule| rule["ruleId"] != "manager");
    }
    let (status, body) = cell.post(
        APPLY_PATH,
        "owner@demo",
        &json!({ "artifacts": narrowed, "expectedVersion": version }),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(cell.tenant.declared_reads_version(), Some(version));
    cell.tenant
        .run_due(None, 1_800_000_000_000)
        .map_err(|refusal| format!("{refusal:?}"))?;
    let applied = cell
        .tenant
        .declared_reads_version()
        .ok_or("no read rules")?;
    assert!(applied > version, "{applied} after {version}");
    let (status, body) = cell.get(&object("shift-other"), "manager@demo");
    assert_eq!(status, 403, "{body}");
    Ok(())
}

fn object(id: &str) -> String {
    format!("/v1/objects/{TILL}/{id}")
}

fn counts(cell: &mut Cell, who: &str) -> TestResult<Option<u64>> {
    let (status, body) = cell.get("/v1/definitions", who);
    assert_eq!(status, 200, "{who}: {body}");
    let document: Value = serde_json::from_str(&body)?;
    Ok(document
        .pointer(&format!("/objectCounts/{TILL}/count"))
        .and_then(Value::as_u64))
}

/// Point get, list and catalog counts: the manager reads both shifts; the
/// cashier discovers only their own (the other is absent and uncounted); a
/// member, a viewer, an admin and an owner get one opaque 403 whether or not
/// the shift exists, and no count.
#[test]
fn point_list_and_counts_follow_the_declared_till_rules() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = provisioned(&dir.path().join("till.sqlite"))?;

    let (status, body) = cell.get(&object("shift-other"), "manager@demo");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(HIDDEN), "{body}");
    let (status, body) = cell.get(&format!("/v1/objects/{TILL}"), "manager@demo");
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("shift-own") && body.contains("shift-other"),
        "{body}"
    );
    assert_eq!(counts(&mut cell, "manager@demo")?, Some(2));

    let (status, body) = cell.get(&object("shift-own"), "cashier@demo");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("12345"), "{body}");
    let (status, body) = cell.get(&object("shift-other"), "cashier@demo");
    assert_eq!(status, 404, "{body}");
    assert!(!body.contains(HIDDEN), "{body}");
    let (_, missing) = cell.get(&object("shift-none"), "cashier@demo");
    assert_eq!(body, missing, "a hidden shift answers as an absent one");
    let (status, body) = cell.get(&format!("/v1/objects/{TILL}"), "cashier@demo");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("shift-own"), "{body}");
    assert!(
        !body.contains("shift-other") && !body.contains(HIDDEN),
        "{body}"
    );
    assert_eq!(counts(&mut cell, "cashier@demo")?, Some(1));

    for who in OUTSIDERS {
        let (status, existing) = cell.get(&object("shift-own"), who);
        assert_eq!(status, 403, "{who}: {existing}");
        let (_, missing) = cell.get(&object("shift-none"), who);
        assert_eq!(existing, missing, "{who}: discovery through the refusal");
        let (status, body) = cell.get(&format!("/v1/objects/{TILL}"), who);
        assert_eq!(status, 403, "{who}: {body}");
        assert!(!body.contains("shift-"), "{who}: {body}");
        assert_eq!(counts(&mut cell, who)?, None, "{who}");
    }
    Ok(())
}

/// Profiles, facets, export, links, lineage, findings and history never
/// show a shift its reader may not read.
#[test]
fn every_other_object_read_path_hides_the_denied_shift() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = provisioned(&dir.path().join("till.sqlite"))?;
    let collection_paths = [
        format!("/v1/objects/{TILL}:profile"),
        format!("/v1/objects/{TILL}:facets"),
        format!("/v1/objects/{TILL}:export"),
    ];
    let row_paths = ["links", "lineage", "findings", "history"]
        .map(|leaf| format!("{}/{leaf}", object("shift-other")));
    for who in OUTSIDERS.into_iter().chain(["cashier@demo"]) {
        for path in collection_paths.iter().chain(&row_paths) {
            let (status, body) = cell.get(path, who);
            assert!(!body.contains(HIDDEN), "{who} {path}: {status} {body}");
            if OUTSIDERS.contains(&who) {
                assert_ne!(status, 200, "{who} {path}: {body}");
            }
        }
        for path in &row_paths {
            let (status, body) = cell.get(path, who);
            assert_ne!(status, 200, "{who} {path}: {body}");
        }
    }
    for path in &row_paths {
        let (status, body) = cell.get(path, "manager@demo");
        assert_ne!(status, 403, "manager {path}: {body}");
    }
    Ok(())
}

/// MCP tool calls re-enter the same routes as the caller (and Rivet live
/// subscriptions answer the same GETs): the declared rules decide them too.
#[test]
fn mcp_tool_calls_follow_the_declared_till_rules() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = provisioned(&dir.path().join("till.sqlite"))?;
    let tool = |cell: &mut Cell, who: &str, name: &str, arguments: &Value| {
        let message = json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        });
        let response = cell.call("POST", MCP_PATH, QUERY, who, &message.to_string());
        (response.status, response.body)
    };
    let query = json!({ "type": TILL });
    let get = json!({ "type": TILL, "id": "shift-other" });
    for who in OUTSIDERS.into_iter().chain(["cashier@demo"]) {
        for (name, arguments) in [("norn_query_objects", &query), ("norn_get_object", &get)] {
            let (_, body) = tool(&mut cell, who, name, arguments);
            assert!(!body.contains(HIDDEN), "{who} {name}: {body}");
        }
    }
    let (status, body) = tool(&mut cell, "manager@demo", "norn_get_object", &get);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(HIDDEN), "{body}");
    Ok(())
}
