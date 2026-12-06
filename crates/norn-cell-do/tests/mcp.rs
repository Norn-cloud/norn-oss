//! `POST /v1/mcp` over the analytics cell: the catalog an assistant sees, and
//! each tool call answered exactly as the route it loops back into answers
//! the same caller (MCP-CATALOG-1).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "route correspondence"
)]
use crate::hosted::request as http_request;
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::analytics::{self, DemoQuestions, QUESTION};
use norn_cell_do::mcp::MCP_PATH;
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::server::{self, Response};
use serde_json::{Value, json};

const SCOPE: &str = "orgId=org_demo&environmentId=analytics";
const VIEWER: Option<&str> = Some("Bearer fixture:admin@demo");
const GUEST: Option<&str> = Some("Bearer fixture:guest@demo");
const STRANGER: Option<&str> = Some("Bearer fixture:stranger@demo");
const SECRET: [u8; 32] = [5; 32];

type Cell = (DevHost<NativeEngine>, DemoQuestions, FixturePrincipals);

fn cell() -> Cell {
    let engine = NativeEngine::open_in_memory().unwrap();
    let scope = analytics::analytics_scope();
    let opened = analytics::provision(engine, &scope).unwrap();
    let (host, principals) =
        crate::hosted::fixture_host(opened.store, scope.clone(), DEMO_FIXTURES).unwrap();
    let runtime = DemoQuestions::new(opened.plan, scope)
        .with_handle_key(&SECRET)
        .with_metrics(opened.definitions, opened.catalog);
    (host, runtime, principals)
}

fn send(
    cell: &Cell,
    method: &str,
    path: &str,
    query: &str,
    auth: Option<&str>,
    body: &str,
) -> Response {
    server::handle_with(
        &cell.0,
        &cell.2,
        Some(&cell.1),
        &http_request(method, path, query, auth, 0, body),
    )
}

fn rpc(cell: &Cell, auth: Option<&str>, message: &Value) -> Response {
    send(cell, "POST", MCP_PATH, SCOPE, auth, &message.to_string())
}

fn result(cell: &Cell, auth: Option<&str>, method: &str, params: &Value) -> Value {
    let response = rpc(
        cell,
        auth,
        &json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(body["id"], 7);
    body["result"].clone()
}

fn tools(cell: &Cell, auth: Option<&str>) -> Vec<Value> {
    result(cell, auth, "tools/list", &json!({"limit": 100}))["tools"]
        .as_array()
        .unwrap()
        .clone()
}

fn call_tool(cell: &Cell, auth: Option<&str>, name: &str, arguments: &Value) -> Value {
    result(
        cell,
        auth,
        "tools/call",
        &json!({"name": name, "arguments": arguments}),
    )
}

fn direct(cell: &Cell, path: &str, query: &str, auth: Option<&str>) -> (u16, Value) {
    let response = send(cell, "GET", path, query, auth, "");
    (
        response.status,
        serde_json::from_str(&response.body).unwrap(),
    )
}

#[test]
fn hosted_schemas_have_constant_size_across_workspace_domains() {
    use norn_projections::tool_manifest::{Domains, ToolManifest, route_tool};
    let paths = norn_api::tool_catalog::tool_operations().unwrap();
    let manifest =
        ToolManifest::from_openapi_paths(&serde_json::from_value(paths).unwrap()).unwrap();
    let types = (0..50)
        .map(|id| format!("test.Type{id}"))
        .collect::<Vec<_>>();
    let questions = (0..25)
        .map(|id| format!("test.question_{id}"))
        .collect::<Vec<_>>();
    let render = |object_types, questions| {
        let domains = Domains {
            object_types,
            questions,
        };
        let tools = manifest
            .tools()
            .iter()
            .map(|tool| route_tool(tool, &domains))
            .collect::<Vec<_>>();
        serde_json::to_string(&tools).unwrap()
    };
    assert_eq!(render(&[], &[]), render(&types, &questions));

    let cell = cell();
    let tools = tools(&cell, VIEWER);
    for (name, pointer) in [
        (
            "norn_evaluate",
            "/inputSchema/properties/question/properties/aggregate",
        ),
        (
            "norn_optimize",
            "/inputSchema/$defs/OptimizeVariable/properties/lower",
        ),
        ("norn_trace_answer", "/inputSchema/properties/knownAsOf"),
        ("norn_trace_evaluated", "/inputSchema/properties/nowMs"),
    ] {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        assert!(tool.pointer(pointer).is_some(), "{name}: {pointer}");
    }
}

#[test]
fn only_post_from_a_verified_caller_in_the_cells_own_scope_is_served() {
    let cell = cell();
    let get = send(&cell, "GET", MCP_PATH, SCOPE, VIEWER, "");
    assert_eq!(get.status, 405);
    for method in ["initialize", "tools/list", "tools/call", "ping"] {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {"protocolVersion": "2025-11-25", "name": "norn_catalog"}}).to_string();
        for (query, auth) in [
            (SCOPE, None),
            (SCOPE, STRANGER),
            ("orgId=org_demo&environmentId=dev", VIEWER),
            ("orgId=org_other&environmentId=analytics", VIEWER),
            ("orgId=org_demo", VIEWER),
        ] {
            let refused = send(&cell, "POST", MCP_PATH, query, auth, &message);
            let catalog = send(&cell, "GET", "/v1/definitions", query, auth, "");
            assert_eq!(
                (refused.status, refused.body.as_str()),
                (catalog.status, catalog.body.as_str()),
                "{method} {query} {auth:?}"
            );
            assert_eq!(refused.status, 403, "{method} {query} {auth:?}");
        }
    }
}

#[test]
fn a_tool_answers_exactly_what_its_route_answers_the_same_caller() {
    let cell = cell();
    for auth in [VIEWER, GUEST] {
        let (status, answer) = direct(
            &cell,
            &format!("/v1/questions/{QUESTION}/answer"),
            SCOPE,
            auth,
        );
        assert_eq!(status, 200);
        let called = call_tool(&cell, auth, "norn_answer", &json!({"question": QUESTION}));
        assert_eq!(called["isError"], false);
        assert_eq!(called["structuredContent"], answer);
        let text: Value =
            serde_json::from_str(called["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, answer);

        let bucket = answer["rows"]
            .as_object()
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .clone();
        let lineage = answer["lineageRef"].as_str().unwrap();
        let pins = form_urlencoded::Serializer::new(String::new())
            .append_pair("lineageRef", lineage)
            .append_pair("bucket", &bucket)
            .finish();
        let (_, trace) = direct(
            &cell,
            &format!("/v1/questions/{QUESTION}/trace"),
            &format!("{SCOPE}&{pins}"),
            auth,
        );
        let traced = call_tool(
            &cell,
            auth,
            "norn_trace_answer",
            &json!({"question": QUESTION, "lineageRef": lineage, "bucket": bucket}),
        );
        assert_eq!(traced["structuredContent"], trace);
        if let Ok(plain) = serde_json::from_str::<String>(&bucket) {
            let traced = call_tool(
                &cell,
                auth,
                "norn_trace_answer",
                &json!({"question": QUESTION, "lineageRef": lineage, "bucket": plain}),
            );
            assert_eq!(traced["structuredContent"], trace);
        }

        let (_, catalog) = direct(&cell, "/v1/definitions", SCOPE, auth);
        let summary =
            call_tool(&cell, auth, "norn_catalog", &json!({}))["structuredContent"].clone();
        assert_eq!(summary["version"], catalog["version"]);
        assert_eq!(summary["types"][0]["name"], analytics::TYPE);
        assert_eq!(summary["questions"], json!([QUESTION]));
        let search = call_tool(
            &cell,
            auth,
            "norn_catalog",
            &json!({"prefix":"DEMO.", "search":"yield"}),
        );
        assert_eq!(search["structuredContent"]["types"], json!([]));
        assert_eq!(search["structuredContent"]["questions"], json!([QUESTION]));
        let metrics = call_tool(
            &cell,
            auth,
            "norn_question_catalog",
            &json!({"search":"absent"}),
        );
        assert_eq!(metrics["structuredContent"]["metrics"], json!([]));
        let full = call_tool(
            &cell,
            auth,
            "norn_catalog",
            &json!({"detail": "full", "names": [analytics::TYPE]}),
        )["structuredContent"]
            .clone();
        let named: Vec<&Value> = catalog["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|artifact| {
                artifact["artifactId"]
                    .as_str()
                    .unwrap()
                    .contains(analytics::TYPE)
            })
            .collect();
        assert_eq!(
            full["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            named
        );
        assert_eq!(
            call_tool(&cell, auth, "norn_catalog", &json!({"detail": "full"}))["isError"],
            true
        );

        let (_, inbox) = direct(&cell, "/v1/inbox", SCOPE, auth);
        let listed = call_tool(&cell, auth, "norn_inbox", &json!({}));
        assert_eq!(listed["structuredContent"], inbox);
        assert_eq!(
            inbox["sections"].as_array().map(Vec::len),
            Some(3),
            "{inbox}"
        );
    }
}
