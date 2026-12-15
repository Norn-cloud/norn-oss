//! End-to-end HTTP and MCP integration tests for Agent Self-Reporting V1 (#407)
//! over post-Wave-C [`norn_api::CellRuntime`]:
//! - Governed `POST /v1/issues/report` and MCP `report_issue` projection
//! - Fail-closed server-side receipt binding (unknown, cross-principal, cross-tenant)
//! - Strict schema enforcement (zero free-text body, zero untrusted metadata)
//! - Retry-inflation deduplication & deterministic root-cause Issue clustering/ranking
//! - Authenticated `GET /v1/issues` & `GET /v1/issues/{id}` isolation and filtering
//! - Keyed receipt handle disclosure and fail-closed short-key handling

#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test assertions for Agent Self-Reporting V1"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use norn_api::issue_routes::{ISSUES_PATH, IssueDisclosure, REPORT_ISSUE_TOOL, REPORT_PATH, codes};
use norn_api::mcp::ISSUE_RUNTIME_GUIDANCE;
use norn_api::policy::LocalActor;
use norn_api::route_table::{self, AuthzPolicy, RouteEffect};
use norn_api::runtime::{
    CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, HttpResponse, LocalCellPacks,
};
use norn_api::scope::CellScope;
use norn_cell::compute::lineage::keyed_receipt_handle;
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, SqliteCell, StoreOptions};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::FactEvent;
use serde_json::{Value, json};
use tempfile::TempDir;

const DEMO_QUERY: &str = "orgId=org_demo&environmentId=dev";

fn admin() -> LocalActor {
    LocalActor::new("admin@demo", vec!["admin".to_owned()])
}

fn guest() -> LocalActor {
    LocalActor::new("guest@demo", vec!["viewer".to_owned()])
}

struct KeyedDisclosure(Vec<u8>);

impl IssueDisclosure for KeyedDisclosure {
    fn handle_key(&self) -> &[u8] {
        &self.0
    }
}

struct SeededCell {
    _dir: TempDir,
    db_path: PathBuf,
    scope: CellScope,
}

impl SeededCell {
    fn provision(org: &str, env: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("issues.sqlite");
        let scope = CellScope {
            org_id: org.to_owned(),
            environment_id: env.to_owned(),
        };
        let engine = NativeEngine::open(&db_path, StoreOptions::default()).unwrap();
        let _provisioned = CellRuntime::open_engine(
            engine,
            scope.clone(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks::default(),
            None,
        )
        .unwrap();
        Self {
            _dir: dir,
            db_path,
            scope,
        }
    }

    fn reopen_store(&self) -> HostStore<NativeEngine> {
        reopen_store(&self.db_path)
    }

    fn seed_guard_receipt(&self, key: &str, actor: &str, session_id: &str) -> String {
        let store = self.reopen_store();
        let mut cell: SqliteCell<FactEvent, RuntimeObject, RuntimeObject, NativeEngine> =
            SqliteCell::new(
                store,
                self.scope.key(),
                |cmd: &norn_kernel::Command<RuntimeObject>| cmd.payload.clone(),
            )
            .unwrap();
        let event = RuntimeValue::from_json(json!({
            "type": "norn.guard.prompt/1",
            "actor": actor,
            "sessionId": session_id,
        }))
        .unwrap();
        let outcome = cell
            .record_privacy_event(&format!("guard:{actor}:{key}"), event)
            .unwrap();
        outcome.receipt().hash.clone()
    }

    fn open_runtime(&self) -> CellRuntime<NativeEngine> {
        let engine = NativeEngine::open(&self.db_path, StoreOptions::default()).unwrap();
        CellRuntime::open_engine(
            engine,
            self.scope.clone(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks::default(),
            None,
        )
        .unwrap()
    }
}

fn reopen_store(db_path: &Path) -> HostStore<NativeEngine> {
    let engine = NativeEngine::open(db_path, StoreOptions::default()).unwrap();
    let active = HostStore::read_active_definitions(&engine)
        .unwrap()
        .expect("provisioned definitions");
    let retained = norn_api::kernel_set::retained_artifacts(&active.canonical_set).unwrap();
    let model =
        norn_api::kernel_set::serving_model_installed(&retained, &active.model_hash).unwrap();
    HostStore::from_engine(engine, model).unwrap()
}

fn dispatch(
    runtime: &CellRuntime<NativeEngine>,
    method: &str,
    path: &str,
    query: &str,
    actor: Option<&LocalActor>,
    body: String,
) -> HttpResponse {
    let req = HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: BTreeMap::new(),
        body,
    };
    runtime.dispatch(&req, actor)
}

fn expect_json(resp: &HttpResponse, status: u16) -> Value {
    assert_eq!(
        resp.status, status,
        "expected HTTP {status}, got {}: {}",
        resp.status, resp.body
    );
    serde_json::from_str(&resp.body).unwrap()
}

fn post_json(
    runtime: &CellRuntime<NativeEngine>,
    path: &str,
    actor: Option<&LocalActor>,
    body: &Value,
) -> HttpResponse {
    dispatch(runtime, "POST", path, DEMO_QUERY, actor, body.to_string())
}

fn get_issues_http(
    runtime: &CellRuntime<NativeEngine>,
    path: &str,
    extra_query: &str,
    actor: Option<&LocalActor>,
) -> HttpResponse {
    let query = if extra_query.is_empty() {
        DEMO_QUERY.to_owned()
    } else {
        format!("{DEMO_QUERY}&{extra_query}")
    };
    dispatch(runtime, "GET", path, &query, actor, String::new())
}

fn mcp_call(
    runtime: &CellRuntime<NativeEngine>,
    actor: &LocalActor,
    method: &str,
    params: &Value,
) -> Value {
    let resp = post_json(
        runtime,
        "/v1/mcp",
        Some(actor),
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        }),
    );
    expect_json(&resp, 200)
}

fn assert_report_issue_schema(list: &Value) {
    let tools = list["result"]["tools"].as_array().unwrap();
    let report_tool = tools
        .iter()
        .find(|tool| tool["name"] == REPORT_ISSUE_TOOL)
        .expect("report_issue must be projected in MCP tools/list");
    assert_eq!(report_tool["inputSchema"]["additionalProperties"], false);
    let props = report_tool["inputSchema"]["properties"]
        .as_object()
        .unwrap();
    for required_prop in ["category", "receiptId", "tool", "artifactId", "callerModel"] {
        assert!(props.contains_key(required_prop), "missing {required_prop}");
    }
    for forbidden in [
        "details",
        "summary",
        "message",
        "description",
        "body",
        "text",
    ] {
        assert!(!props.contains_key(forbidden), "unexpected {forbidden}");
    }
}

#[test]
fn mcp_projects_report_issue_schema_and_binds_receipt_server_side() {
    let seeded = SeededCell::provision("org_demo", "dev");
    let receipt = seeded.seed_guard_receipt("mcp-bind-1", "admin@demo", "sess-mcp-1");
    let runtime = seeded.open_runtime();
    let caller = admin();

    let list = mcp_call(&runtime, &caller, "tools/list", &json!({"limit": 100}));
    assert_report_issue_schema(&list);

    let call = mcp_call(
        &runtime,
        &caller,
        "tools/call",
        &json!({
            "name": REPORT_ISSUE_TOOL,
            "arguments": {
                "category": "tool_garbage",
                "receiptId": receipt,
                "tool": "norn_query_objects",
                "artifactId": "docs.ScannedDocument",
                "callerModel": "external-llm-alpha"
            }
        }),
    );
    assert_eq!(call["result"]["isError"], false, "{call}");
    let out = &call["result"]["structuredContent"];
    assert_eq!(out["deduplicated"], false);
    assert_eq!(out["tenantId"], "org_demo/dev");
    assert_eq!(out["principal"], "admin@demo");
    assert_eq!(out["sessionId"], "sess-mcp-1");
    assert_eq!(out["category"], "tool_garbage");
    assert_eq!(out["tool"], "norn_query_objects");
    assert_eq!(out["artifactId"], "docs.ScannedDocument");
    assert_eq!(out["callerModel"], "external-llm-alpha");
    assert!(out["definitionsVersion"].as_u64().unwrap() >= 1);
    let model_hash = out["modelHash"].as_str().unwrap();
    assert_ne!(model_hash, "");
    assert_ne!(model_hash, "external-llm-alpha");
    assert_eq!(out["affectedSessions"], 1);
    assert_eq!(out["reportCount"], 1);

    let retry = mcp_call(
        &runtime,
        &caller,
        "tools/call",
        &json!({
            "name": REPORT_ISSUE_TOOL,
            "arguments": {
                "category": "tool_garbage",
                "receiptId": receipt,
                "tool": "norn_query_objects",
                "artifactId": "docs.ScannedDocument"
            }
        }),
    );
    assert_eq!(retry["result"]["isError"], false, "{retry}");
    assert_eq!(retry["result"]["structuredContent"]["deduplicated"], true);
    assert_eq!(
        retry["result"]["structuredContent"]["reportId"],
        out["reportId"]
    );
    assert_eq!(retry["result"]["structuredContent"]["affectedSessions"], 1);
    assert_eq!(retry["result"]["structuredContent"]["reportCount"], 1);

    for code in [
        codes::RECEIPT_UNKNOWN,
        codes::RATE_LIMITED,
        codes::ISSUE_NOT_FOUND,
    ] {
        assert!(
            ISSUE_RUNTIME_GUIDANCE.iter().any(|(c, _, _)| *c == code),
            "missing guidance for {code}"
        );
    }
}

#[test]
fn rejects_free_text_unknown_cross_principal_and_cross_tenant_reports() {
    let seeded_a = SeededCell::provision("org_demo", "dev");
    let seeded_b = SeededCell::provision("org_other", "dev");
    let admin_receipt = seeded_a.seed_guard_receipt("own-1", "admin@demo", "sess-a");
    let cell_b_receipt = seeded_b.seed_guard_receipt("other-cell-1", "admin@demo", "sess-b");
    let runtime_a = seeded_a.open_runtime();
    let admin_actor = admin();
    let guest_actor = guest();

    let free_text_http = post_json(
        &runtime_a,
        REPORT_PATH,
        Some(&admin_actor),
        &json!({
            "category": "tool_garbage",
            "receiptId": admin_receipt,
            "details": "contains sensitive customer PII"
        }),
    );
    assert_eq!(expect_json(&free_text_http, 400)["code"], "request.invalid");

    let free_text_mcp = mcp_call(
        &runtime_a,
        &admin_actor,
        "tools/call",
        &json!({
            "name": REPORT_ISSUE_TOOL,
            "arguments": {
                "category": "tool_garbage",
                "receiptId": admin_receipt,
                "summary": "free text prose"
            }
        }),
    );
    assert_eq!(free_text_mcp["result"]["isError"], true);
    assert_eq!(
        free_text_mcp["result"]["structuredContent"]["code"],
        "request.invalid"
    );

    let unknown = expect_json(
        &post_json(
            &runtime_a,
            REPORT_PATH,
            Some(&guest_actor),
            &json!({"category": "missing_access", "receiptId": "f".repeat(64)}),
        ),
        404,
    );
    assert_eq!(unknown["code"], codes::RECEIPT_UNKNOWN);
    assert_eq!(unknown["category"], "visibility");

    let cross_principal = expect_json(
        &post_json(
            &runtime_a,
            REPORT_PATH,
            Some(&guest_actor),
            &json!({"category": "missing_access", "receiptId": admin_receipt}),
        ),
        404,
    );
    assert_eq!(cross_principal["code"], unknown["code"]);
    assert_eq!(cross_principal["category"], unknown["category"]);

    let cross_tenant = expect_json(
        &post_json(
            &runtime_a,
            REPORT_PATH,
            Some(&admin_actor),
            &json!({"category": "missing_access", "receiptId": cell_b_receipt}),
        ),
        404,
    );
    assert_eq!(cross_tenant["code"], codes::RECEIPT_UNKNOWN);

    let foreign_scope = dispatch(
        &runtime_a,
        "POST",
        REPORT_PATH,
        "orgId=org_other&environmentId=dev",
        Some(&admin_actor),
        json!({"category": "missing_access", "receiptId": admin_receipt}).to_string(),
    );
    assert_eq!(expect_json(&foreign_scope, 403)["code"], "authz.denied");
}

fn report_ok(runtime: &CellRuntime<NativeEngine>, actor: &LocalActor, body: &Value) -> Value {
    expect_json(&post_json(runtime, REPORT_PATH, Some(actor), body), 200)
}

fn assert_issue_list_visibility(
    runtime: &CellRuntime<NativeEngine>,
    admin_actor: &LocalActor,
    guest_actor: &LocalActor,
    shared_issue_id: &Value,
    admin_only_id: &str,
) {
    let filtered = expect_json(
        &get_issues_http(
            runtime,
            ISSUES_PATH,
            "category=stale_or_missing_data&limit=1",
            Some(admin_actor),
        ),
        200,
    );
    assert_eq!(filtered["totalIssues"], 1);
    assert_eq!(filtered["issues"][0]["issueId"], admin_only_id);

    let detail_path = format!("{ISSUES_PATH}/{admin_only_id}");
    let detail = expect_json(
        &get_issues_http(runtime, &detail_path, "", Some(admin_actor)),
        200,
    );
    assert_eq!(detail["issueId"], admin_only_id);

    let guest_list = expect_json(
        &get_issues_http(runtime, ISSUES_PATH, "", Some(guest_actor)),
        200,
    );
    assert_eq!(guest_list["totalIssues"], 1);
    assert_eq!(guest_list["issues"][0]["issueId"], *shared_issue_id);
    assert_eq!(guest_list["issues"][0]["affectedSessions"], 1);
    assert_eq!(
        guest_list["issues"][0]["reports"][0]["principal"],
        "guest@demo"
    );
    let guest_err = expect_json(
        &get_issues_http(runtime, &detail_path, "", Some(guest_actor)),
        404,
    );
    assert_eq!(guest_err["code"], codes::ISSUE_NOT_FOUND);
}

#[test]
fn clusters_ranks_filters_and_enforces_read_visibility_on_issues_endpoints() {
    let seeded = SeededCell::provision("org_demo", "dev");
    let r_admin_1 = seeded.seed_guard_receipt("k-a1", "admin@demo", "sess-a1");
    let r_guest_1 = seeded.seed_guard_receipt("k-g1", "guest@demo", "sess-g1");
    let r_admin_2 = seeded.seed_guard_receipt("k-a2", "admin@demo", "sess-a2");
    let runtime = seeded.open_runtime();
    let admin_actor = admin();
    let guest_actor = guest();

    let first = report_ok(
        &runtime,
        &admin_actor,
        &json!({
            "category": "missing_access", "receiptId": r_admin_1,
            "tool": "norn_get_object", "artifactId": "docs.LedgerEntry", "callerModel": "llm-one"
        }),
    );
    let _advanced = runtime.advance_clock(5_000);
    let second = report_ok(
        &runtime,
        &guest_actor,
        &json!({
            "category": "missing_access", "receiptId": r_guest_1,
            "tool": "norn_get_object", "artifactId": "docs.LedgerEntry", "callerModel": "llm-two"
        }),
    );
    assert_eq!(first["issueId"], second["issueId"]);
    assert_eq!(
        (&second["affectedSessions"], &second["reportCount"]),
        (&json!(1), &json!(1))
    );

    let _advanced = runtime.advance_clock(5_000);
    let third = report_ok(
        &runtime,
        &admin_actor,
        &json!({
            "category": "stale_or_missing_data", "receiptId": r_admin_2,
            "tool": "norn_query_objects", "artifactId": "docs.ScannedDocument"
        }),
    );
    assert_ne!(third["issueId"], first["issueId"]);

    let listed = expect_json(
        &get_issues_http(&runtime, ISSUES_PATH, "", Some(&admin_actor)),
        200,
    );
    assert_eq!(
        (&listed["tenantId"], &listed["totalIssues"]),
        (&json!("org_demo/dev"), &json!(2))
    );
    let issues = listed["issues"].as_array().unwrap();
    assert_eq!(issues[0]["issueId"], first["issueId"]);
    assert_eq!(
        (
            &issues[0]["affectedSessions"],
            &issues[0]["affectedPrincipals"]
        ),
        (&json!(2), &json!(2))
    );
    assert_eq!(issues[0]["reports"].as_array().unwrap().len(), 2);
    assert_eq!(issues[0]["callerModels"], json!(["llm-one", "llm-two"]));
    assert_eq!(issues[1]["issueId"], third["issueId"]);

    let admin_only_id = third["issueId"].as_str().unwrap();
    assert_issue_list_visibility(
        &runtime,
        &admin_actor,
        &guest_actor,
        &first["issueId"],
        admin_only_id,
    );
}

#[test]
fn disclosure_runtime_projects_keyed_handles_and_refuses_self_report_receipt() {
    let key = [5_u8; 32];
    let seeded = SeededCell::provision("org_demo", "dev");
    let raw_hash = seeded.seed_guard_receipt("disc-guard-1", "guest@demo", "sess-disc");
    let runtime = seeded
        .open_runtime()
        .with_issue_disclosure(Arc::new(KeyedDisclosure(key.to_vec())));
    let guest_actor = guest();

    let expected_keyed = keyed_receipt_handle(&key, &raw_hash);
    assert_ne!(raw_hash, expected_keyed);

    let reported = expect_json(
        &post_json(
            &runtime,
            REPORT_PATH,
            Some(&guest_actor),
            &json!({
                "category": "tool_garbage",
                "receiptId": raw_hash,
                "tool": "norn_query_objects",
                "artifactId": "demo.Yield"
            }),
        ),
        200,
    );
    assert_eq!(reported["receiptId"], expected_keyed);
    let issue_id = reported["issueId"].as_str().unwrap();

    let listed = expect_json(
        &get_issues_http(&runtime, ISSUES_PATH, "", Some(&guest_actor)),
        200,
    );
    assert_eq!(
        listed["issues"][0]["reports"][0]["receiptId"],
        expected_keyed
    );

    let detail = expect_json(
        &get_issues_http(
            &runtime,
            &format!("{ISSUES_PATH}/{issue_id}"),
            "",
            Some(&guest_actor),
        ),
        200,
    );
    assert_eq!(detail["reports"][0]["receiptId"], expected_keyed);

    // Self-report receipt itself must be refused if supplied back as receiptId.
    let self_report_raw = {
        let store = seeded.reopen_store();
        let reader = store.read();
        reader
            .receipts_after(0, 64)
            .unwrap()
            .into_iter()
            .find(|r| {
                r.body
                    .idempotency_key
                    .as_deref()
                    .is_some_and(|idem| idem.starts_with("issue-report:"))
            })
            .unwrap()
            .hash
    };
    let self_err = expect_json(
        &post_json(
            &runtime,
            REPORT_PATH,
            Some(&guest_actor),
            &json!({"category": "other", "receiptId": self_report_raw}),
        ),
        404,
    );
    assert_eq!(self_err["code"], codes::RECEIPT_UNKNOWN);
}

#[test]
fn disclosure_runtime_fails_closed_on_short_lineage_key() {
    let seeded = SeededCell::provision("org_demo", "dev");
    let runtime = seeded
        .open_runtime()
        .with_issue_disclosure(Arc::new(KeyedDisclosure([1_u8; 8].to_vec())));
    let guest_actor = guest();

    let bad_post = expect_json(
        &post_json(
            &runtime,
            REPORT_PATH,
            Some(&guest_actor),
            &json!({"category": "tool_garbage", "receiptId": "a".repeat(64)}),
        ),
        500,
    );
    assert_eq!(bad_post["code"], "host.error");

    let bad_list = expect_json(
        &get_issues_http(&runtime, ISSUES_PATH, "", Some(&guest_actor)),
        500,
    );
    assert_eq!(bad_list["code"], "host.error");

    let bad_detail = expect_json(
        &get_issues_http(
            &runtime,
            &format!("{ISSUES_PATH}/iss_0000"),
            "",
            Some(&guest_actor),
        ),
        500,
    );
    assert_eq!(bad_detail["code"], "host.error");
}

#[test]
fn issues_routes_enforce_authz_methods_and_route_table() {
    let seeded = SeededCell::provision("org_demo", "dev");
    let runtime = seeded.open_runtime();
    let viewer = guest();

    // Authz precedes body decoding: unauthenticated malformed JSON gets 403, not 400.
    let unauth_post = dispatch(
        &runtime,
        "POST",
        REPORT_PATH,
        DEMO_QUERY,
        None,
        "{bad".to_owned(),
    );
    assert_eq!(expect_json(&unauth_post, 403)["code"], "authz.denied");

    assert_eq!(get_issues_http(&runtime, ISSUES_PATH, "", None).status, 403);
    assert_eq!(
        get_issues_http(&runtime, &format!("{ISSUES_PATH}/iss_0000"), "", None).status,
        403
    );
    assert_eq!(post_json(&runtime, "/v1/mcp", None, &json!({})).status, 403);

    assert_eq!(
        get_issues_http(&runtime, ISSUES_PATH, "", Some(&viewer)).status,
        200
    );
    assert_eq!(
        get_issues_http(&runtime, REPORT_PATH, "", Some(&viewer)).status,
        405
    );
    assert_eq!(
        post_json(&runtime, ISSUES_PATH, Some(&viewer), &json!({})).status,
        405
    );
    assert_eq!(
        post_json(
            &runtime,
            &format!("{ISSUES_PATH}/iss_0000"),
            Some(&viewer),
            &json!({})
        )
        .status,
        405
    );
    assert_eq!(
        expect_json(
            &get_issues_http(&runtime, ISSUES_PATH, "bogus=1", Some(&viewer)),
            400
        )["code"],
        "request.invalid"
    );

    let report_meta = route_table::lookup("POST", REPORT_PATH).expect("report route");
    assert_eq!(report_meta.authz, AuthzPolicy::CellAuthz);
    assert_eq!(report_meta.effect, RouteEffect::Commits);

    let list_meta = route_table::lookup("GET", ISSUES_PATH).expect("list route");
    assert_eq!(list_meta.authz, AuthzPolicy::CellAuthz);
    assert_eq!(list_meta.effect, RouteEffect::Reads);

    let detail_meta = route_table::lookup("GET", "/v1/issues/iss_abc").expect("detail route");
    assert_eq!(detail_meta.authz, AuthzPolicy::CellAuthz);
    assert_eq!(detail_meta.effect, RouteEffect::Reads);
}
