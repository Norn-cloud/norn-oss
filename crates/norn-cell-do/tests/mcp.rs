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

fn result(cell: &Cell, auth: Option<&str>, method: &str, params: &Value) -> Value {
    let message = json!({"jsonrpc":"2.0","id":7,"method":method,"params":params}).to_string();
    let response = send(cell, "POST", MCP_PATH, SCOPE, auth, &message);
    assert_eq!(response.status, 200, "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(body["id"], 7);
    body["result"].clone()
}

fn call_tool(cell: &Cell, auth: Option<&str>, name: &str, arguments: &Value) -> Value {
    result(
        cell,
        auth,
        "tools/call",
        &json!({"name": name, "arguments": arguments}),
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
    assert_eq!(send(&cell, "GET", MCP_PATH, SCOPE, VIEWER, "").status, 405);
    let list = result(&cell, VIEWER, "tools/list", &json!({"limit":100}));
    let tools = list["tools"].as_array().unwrap();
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
fn a_tool_answers_exactly_what_its_route_answers_the_same_caller() {
    let cell = cell();
    for auth in [VIEWER, GUEST] {
        let read = |path: &str, query: &str| {
            crate::hosted::document(&send(&cell, "GET", path, query, auth, ""))
        };
        let invoke = |name, args| call_tool(&cell, auth, name, &args);
        let content = |name, args| invoke(name, args)["structuredContent"].clone();
        let base = format!("/v1/questions/{QUESTION}");
        let (status, answer) = read(&format!("{base}/answer"), SCOPE);
        assert_eq!(status, 200);
        let called = invoke("norn_answer", json!({"question": QUESTION}));
        assert_eq!(called["isError"], false);
        assert_eq!(called["structuredContent"], answer);
        let text: Value =
            serde_json::from_str(called["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, answer);

        let bucket = answer["rows"].as_object().unwrap().keys().next().unwrap();
        let lineage = answer["lineageRef"].as_str().unwrap();
        let pins = form_urlencoded::Serializer::new(String::new())
            .append_pair("lineageRef", lineage)
            .append_pair("bucket", bucket)
            .finish();
        let (_, trace) = read(&format!("{base}/trace"), &format!("{SCOPE}&{pins}"));
        let plain = serde_json::from_str::<String>(bucket).ok();
        for bucket in std::iter::once(bucket.as_str()).chain(plain.as_deref()) {
            let args = json!({"question":QUESTION,"lineageRef":lineage,"bucket":bucket});
            assert_eq!(content("norn_trace_answer", args), trace);
        }

        let (_, catalog) = read("/v1/definitions", SCOPE);
        let summary = content("norn_catalog", json!({}));
        assert_eq!(summary["version"], catalog["version"]);
        assert_eq!(summary["types"][0]["name"], analytics::TYPE);
        assert_eq!(summary["questions"], json!([QUESTION]));
        let search = content("norn_catalog", json!({"prefix":"DEMO.","search":"yield"}));
        assert_eq!(search["types"], json!([]));
        assert_eq!(search["questions"], json!([QUESTION]));
        let metrics = content("norn_question_catalog", json!({"search":"absent"}));
        assert_eq!(metrics["metrics"], json!([]));
        let full = content(
            "norn_catalog",
            json!({"detail":"full","names":[analytics::TYPE]}),
        );
        let mut artifacts = catalog["artifacts"].as_array().unwrap().clone();
        artifacts.retain(|artifact| {
            artifact["artifactId"]
                .as_str()
                .unwrap()
                .contains(analytics::TYPE)
        });
        assert_eq!(full["artifacts"], json!(artifacts));
        assert_eq!(
            invoke("norn_catalog", json!({"detail":"full"}))["isError"],
            true
        );

        let (_, inbox) = read("/v1/inbox", SCOPE);
        assert_eq!(content("norn_inbox", json!({})), inbox);
        assert_eq!(inbox["sections"].as_array().map(Vec::len), Some(3));
    }
}
