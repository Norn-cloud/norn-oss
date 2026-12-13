//! TENANT-ISOLATION-1: live cells, vacant cells and the storage-free gate agree for outsiders.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::too_many_lines,
    reason = "tenant isolation correspondence"
)]

use crate::hosted::request as http_request;
use crate::hosted::{ISSUER, NOW, json_of, jwks, key, scope, scope_query as query, sign_with};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use norn_testkit::hegel::generators::{booleans, integers};

use super::governed;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::SigningKey;
use norn_api::scope::CellScope;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, CommitBatch, FactWriteRow, MAIN_WORLD};
use norn_cell_do::analytics::{self};
use norn_cell_do::connect::Connect;
use norn_cell_do::policy::{CallerSlot, DEMO_GRANTS};
use norn_cell_do::principal::{PrincipalResolver, TokenPrincipals};
use norn_cell_do::seed;
use norn_cell_do::server::{Response, Route};
use norn_cell_do::tenant::{ACCESS_DECIDE_PATH, Served, Tenant};
use norn_testkit::hegel::generators::integers;
use serde_json::{Value, json};

const LINEAGE_KEY: [u8; 32] = [7; 32];
const A: &str = "org_a";
const ROLES: [&str; 4] = ["owner", "admin", "member", "viewer"];
const ITEMS: &str = "/v1/objects/canon.Item";
const REQUESTED: &str = "/v1/decisions:requested";
const B_ITEM: &str = "B-ONLY-ITEM-7";

struct Counting {
    inner: NativeEngine,
    calls: Rc<Cell<u64>>,
}

impl Counting {
    fn new(calls: &Rc<Cell<u64>>) -> Self {
        Self {
            inner: NativeEngine::open_in_memory().unwrap(),
            calls: Rc::clone(calls),
        }
    }

    fn tick(&self) {
        self.calls.set(self.calls.get() + 1);
    }
}

impl SqlEngine for Counting {
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.inner.definition_writes(f)
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.tick();
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.tick();
        self.inner.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.tick();
        self.inner.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.tick();
        self.inner.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }
    norn_cell::forward_sql_read_isolation!(inner);
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.tick();
        self.inner.read_cache_revision()
    }
}

fn signed(signer: &SigningKey, kind: &str, org: &str, role: &str) -> String {
    let amr = if kind == "service" {
        "api_key"
    } else {
        "password"
    };
    let sub = format!("{role}-of-{org}");
    let mut norn = json!({ "kind": kind, "org": org, "role": role, "amr": amr });
    if kind == "user" {
        norn["accountablePerson"] = json!(sub);
    }
    let claims = json!({ "iss": ISSUER, "aud": "norn-host", "sub": sub,
            "iat": NOW - 10, "exp": NOW + 290, "norn": norn });
    sign_with(signer, &claims)
}

fn user(org: &str, role: &str) -> String {
    signed(key(), "user", org, role)
}

struct Counted {
    inner: TokenPrincipals,
    resolves: Cell<u64>,
}

impl PrincipalResolver for Counted {
    fn resolve(&self, authorization: Option<&str>, now: u64) -> Option<String> {
        self.resolves.set(self.resolves.get() + 1);
        self.inner.resolve(authorization, now)
    }
    fn end_request(&self) {
        self.inner.end_request();
    }
    fn caller(&self) -> Option<&CallerSlot> {
        self.inner.caller()
    }
}

struct Host {
    tenant: Tenant<Counting>,
    tokens: Counted,
    connect: Connect,
    calls: Rc<Cell<u64>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Answer {
    response: Response,
    calls: u64,
    engine: bool,
    resolves: u64,
    continued: bool,
    scheduled: bool,
}

fn connect() -> Connect {
    let vars = json!({
        "NORN_S3_ENDPOINT": "https://storage.example.test",
        "NORN_S3_BUCKET": "uploads-bucket",
        "NORN_S3_ACCESS_KEY_ID": "key-id",
        "NORN_S3_SECRET_ACCESS_KEY": "secret",
    });
    Connect::new(&scope("org_a", "prod"), "[]", &vars.to_string()).unwrap()
}

fn host(tenant: Tenant<Counting>, calls: Rc<Cell<u64>>) -> Host {
    let mut tenant = tenant.with_receipt_handles(Some(&LINEAGE_KEY)).unwrap();
    tenant.enable_analytics(
        norn_api::olap_credential::Issuer::parse(&format!(
            "k1:{}",
            URL_SAFE_NO_PAD.encode([7_u8; 32])
        ))
        .unwrap(),
        norn_cell::analytics::AnalyticalEngineId::DuckDb,
    );
    let tokens = Counted {
        inner: TokenPrincipals::new(
            ISSUER,
            &jwks(),
            tenant.scope().clone(),
            tenant.caller(),
            NOW,
        )
        .unwrap(),
        resolves: Cell::new(0),
    };
    Host {
        tenant,
        tokens,
        connect: connect(),
        calls,
    }
}

fn seeded(scope: &CellScope, own: Option<&str>) -> Host {
    let calls = Rc::new(Cell::new(0));
    let mut store = seed::provision(Counting::new(&calls), scope).unwrap();
    if let Some(id) = own {
        let text = |value: &str| norn_ir::RuntimeValue::from(value);
        let floor = store.read().clock_floor().unwrap();
        store = governed::commit_owned(
            store,
            &CommitBatch {
                world: MAIN_WORLD.into(),
                scope: scope.key(),
                logical_time: floor.max(1),
                writes: vec![FactWriteRow::Put {
                    object_type: "canon.Item".into(),
                    key: id.into(),
                    values: BTreeMap::from([
                        ("id".to_owned(), text(id)),
                        ("code".to_owned(), text("B-ONLY")),
                        ("label".to_owned(), text("Tenant B's own item")),
                    ]),
                }],
                ..CommitBatch::default()
            },
        )
        .unwrap()
        .0;
    }
    let tenant = Tenant::seeded(scope.clone(), &DEMO_GRANTS, store, None).unwrap();
    host(tenant, calls)
}

fn vacant(scope: &CellScope) -> Host {
    let calls = Rc::new(Cell::new(0));
    let opened = Rc::clone(&calls);
    let tenant = Tenant::open(
        scope.clone(),
        &DEMO_GRANTS,
        Box::new(move || Ok(Counting::new(&opened))),
        Some(&LINEAGE_KEY),
    )
    .unwrap();
    assert!(!tenant.is_provisioned());
    host(tenant, calls)
}

impl Host {
    fn at(&mut self, role: &str, method: &str, path: &str, body: &Value, status: u16) -> Value {
        let scope = self.tenant.scope();
        let (at, auth) = (query(scope), user(&scope.org_id, role));
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let answer = send(self, method, path, &at, Some(&auth), &body);
        assert_eq!(
            answer.response.status, status,
            "{method} {path}: {}",
            answer.response.body
        );
        json_of(&answer.response)
    }

    fn get(&mut self, role: &str, path: &str, status: u16) -> Value {
        self.at(role, "GET", path, &Value::Null, status)
    }
}

fn send(
    host: &mut Host,
    method: &str,
    path: &str,
    query: &str,
    auth: Option<&str>,
    body: &str,
) -> Answer {
    drop(host.tenant.take_engine_call(NOW * 1000));
    let due = host.tenant.next_due().unwrap();
    host.calls.set(0);
    host.tokens.resolves.set(0);
    let request = http_request(method, path, query, auth, NOW, body);
    let (response, continued) =
        match host
            .tenant
            .serve(Some(&mut host.connect), &host.tokens, &request, NOW * 1000)
        {
            Served::Connect(routed) => (
                routed.response,
                routed.then.is_some() || routed.start_sync.is_some(),
            ),
            Served::Cell(response) => (response, false),
        };
    let calls = host.calls.get();
    let resolves = host.tokens.resolves.get();
    let response = Response {
        status: response.status,
        body: without_incident_ids(&response.body),
    };
    Answer {
        response,
        calls,
        engine: host.tenant.take_engine_call(NOW * 1000).is_some(),
        resolves,
        continued,
        scheduled: host.tenant.next_due().unwrap() != due,
    }
}

fn without_incident_ids(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find("\"inc-") {
        let (head, tail) = rest.split_at(at + 1);
        out.push_str(head);
        let end = tail.find('"').unwrap_or(tail.len());
        out.push_str("<incident>");
        rest = tail.get(end..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

fn tenant_b() -> (Host, Ids) {
    let scope = seed::demo_scope();
    let mut b = seeded(&scope, Some(B_ITEM));
    let mut artifacts: Vec<Value> = serde_json::from_str(include_str!(
        "../../../tools/norn-ts/fixtures/flows/ask.ir.json"
    ))
    .unwrap();
    for artifact in &mut artifacts {
        artifact["scope"] = json!({"orgId": scope.org_id,"environmentId":scope.environment_id});
    }
    let definition = "ops.approve_refund";
    let run = "refund-b-7";
    let mut body = json!({"kind":"flow","id":definition,"payload":{
        "flow":{"id":definition,"version":"1.0.0","title":"Approve a refund"},"artifacts":artifacts}});
    let admitted = b.at("owner", "POST", "/v1/definitions:admit", &body, 200);
    body["signoff"] = json!({"restatementSha256":admitted["restatementSha256"]});
    b.at("owner", "POST", "/v1/definitions:install", &body, 200);
    b.at(
        "admin",
        "POST",
        "/v1/runs",
        &json!({"flow":definition,"runId":run}),
        201,
    );
    let at = format!("{}&state=pending", query(&scope));
    let decisions = send(
        &mut b,
        "GET",
        "/v1/decisions",
        &at,
        Some(&user(&scope.org_id, "admin")),
        "",
    );
    assert_eq!(decisions.response.status, 200);
    let decision = json_of(&decisions.response)["items"][0]["id"]
        .as_str()
        .unwrap()
        .into();
    let items = b.get("owner", ITEMS, 200);
    assert!(
        items["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["id"] == B_ITEM)
    );
    (
        b,
        Ids {
            scope,
            kind: "canon.Item",
            object: B_ITEM.into(),
            decision,
            run: run.into(),
            definition,
            question: "on_hand",
        },
    )
}

const ACTION: &str = "canon.rename";
const TRANSFORM: &str = "ops.daily";

#[derive(Clone, Debug)]
struct Ids {
    scope: CellScope,
    kind: &'static str,
    object: String,
    decision: String,
    run: String,
    definition: &'static str,
    question: &'static str,
}

impl Ids {
    fn names(&self) -> [&str; 7] {
        let (row, guard, upload, connection) = if self.scope.org_id.starts_with('z') {
            ("zzzzz", "zzzzzzzzz", "zzzzzzzzzz", "zzzzzzzzz")
        } else {
            ("row-1", "guard-b-1", "upload-b-1", "acme.main")
        };
        [
            &self.object,
            &self.decision,
            &self.run,
            row,
            guard,
            upload,
            connection,
        ]
    }

    fn nowhere(&self) -> Self {
        let blank = |id: &str| "z".repeat(id.len());
        Self {
            scope: scope(
                &blank(&self.scope.org_id),
                &blank(&self.scope.environment_id),
            ),
            object: blank(&self.object),
            decision: blank(&self.decision),
            run: blank(&self.run),
            ..self.clone()
        }
    }

    fn normalized(&self, body: &str) -> String {
        self.names()
            .into_iter()
            .fold(body.to_owned(), |body, id| body.replace(id, "<id>"))
    }
}

type Probe = (&'static str, String, String);

fn probes(route: Route, ids: &Ids) -> Vec<Probe> {
    use Route::*;
    if route == Mcp {
        return mcp_probes(ids);
    }
    let (method, template) = route.signature();
    let [object, decision, run, row, guard, upload, connection] = ids.names();
    let apply = json!({"artifacts":[],"expectedVersion":1});
    let start = json!({"flow":ids.definition,"runId":format!("{run}-x")});
    let approve = json!({"choice":"approve","idempotencyKey":"k-1"});
    let act = json!({"input":{"id":object},"idempotencyKey":"k-1"});
    let (id, payload) = [
        (Definition, (ids.definition, json!({}))),
        (DefinitionRetire, (ids.definition, json!({}))),
        (Run, (run, json!({}))),
        (GuardRestore, (guard, json!({}))),
        (SourceSync, (connection, json!({}))),
        (DefinitionsPlan, (object, json!({"artifacts":[]}))),
        (DefinitionsApply, (object, apply)),
        (Action, (object, json!({"input":{"id":object}}))),
        (GuardPrompt, (object, json!({"prompt":object}))),
        (UploadBegin, (object, json!({"name":"rows.csv"}))),
        (RunStart, (object, start)),
        (Decide, (decision, approve)),
        (ScenarioFork, (object, json!({"name":"what-if"}))),
        (ScenarioAction, (object, act)),
        (UploadComplete, (upload, json!({}))),
        (UploadDefine, (upload, json!({}))),
        (UploadLoad, (upload, json!({}))),
        (UploadRead, (object, json!({"upload":upload}))),
        (DatasetLoad, (object, json!({"upload":upload}))),
    ]
    .into_iter()
    .find_map(|(endpoint, probe)| (endpoint == route).then_some(probe))
    .unwrap_or_else(|| (object, json!({})));
    let mut path = template.to_owned();
    for (field, value) in [
        ("type", ids.kind),
        ("id", id),
        ("actionId", ACTION),
        ("viewId", "view-1"),
        ("question", ids.question),
        ("stageId", "stg-1"),
        ("index", "0"),
        ("transform", TRANSFORM),
        ("row", if route == DatasetLineage { "1" } else { row }),
        ("scenarioId", "scn-1"),
        ("compiler", "variance"),
        ("op", "forecast"),
    ] {
        path = path.replace(&format!("{{{field}}}"), value);
    }
    let body = if ["GET", "DELETE"].contains(&method) {
        String::new()
    } else {
        payload.to_string()
    };
    vec![(method, path, body)]
}

fn mcp_tools(ids: &Ids) -> Vec<(&'static str, Value)> {
    let (kind, object, question) = (ids.kind, &ids.object, ids.question);
    let target = json!({"type": kind, "id": object});
    let get = json!({"type": kind, "id": object, "include": ["links", "findings", "lineage"]});
    let propose = json!({"kind": "dashboard", "id": "studio.dashboard.d1", "payload": {}});
    let apply = json!({"artifacts": [], "expectedVersion": 1});
    let act = json!({"action": ACTION, "input": {"id": object}});
    let trace = |v: Value| json!({"question": v, "lineageRef": object, "bucket": 0});
    let compose = json!({"sql": "SELECT 1", "inputs": []});
    let dataset = json!({"op": "iceberg_export", "objectType": kind});
    let analyze = json!({"compiler": "variance", "payload": {}});
    let by_kind = json!({"type": kind});
    let mut tools = vec![
        ("norn_get_object", get),
        ("norn_explain", json!({"code": "authz.denied"})),
        ("norn_plan_definitions", json!({"artifacts": []})),
        ("norn_apply_definitions", apply),
        ("norn_answer", json!({"question": question})),
        ("norn_trace_answer", trace(json!(question))),
        ("norn_evaluate", json!({"question": {}})),
        ("norn_trace_evaluated", trace(json!({}))),
        ("norn_propose_definition", propose),
        ("norn_optimize", json!({"kind": "lp"})),
        ("norn_compose_questions", compose),
        ("norn_call_action", act),
        ("norn_scenario", json!({"op": "fork", "name": "isolation"})),
        ("norn_scenario", json!({"op": "list"})),
        ("norn_dataset", dataset),
        ("norn_audit_proof", json!({"op": "checkpoint"})),
        ("norn_analyze", analyze),
        ("norn_science", json!({"op": "forecast", "payload": {}})),
        ("norn_resolve_entities", json!({"records": []})),
    ];
    let no_arg_tools =
        "norn_catalog norn_inbox norn_list_definitions norn_question_catalog norn_list_metrics";
    tools.extend(no_arg_tools.split(' ').map(|name| (name, json!({}))));
    let kind_tools = "norn_query_objects norn_profile_type norn_list_held";
    tools.extend(kind_tools.split(' ').map(|name| (name, by_kind.clone())));
    let target_tools = "norn_object_links norn_trace_object norn_get_findings";
    tools.extend(target_tools.split(' ').map(|name| (name, target.clone())));
    let scenario_ops = "get diff propose discard";
    let scn = |op| ("norn_scenario", json!({"op": op, "scenarioId": "scn-1"}));
    tools.extend(scenario_ops.split(' ').map(scn));
    tools
}

fn mcp_probes(ids: &Ids) -> Vec<Probe> {
    let rpc = |method: &str, params: Value| {
        (
            "POST",
            "/v1/mcp".to_owned(),
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
        )
    };
    let mut rows = vec![
        rpc(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}),
        ),
        rpc("tools/list", json!({})),
        rpc("ping", json!({})),
    ];
    for (name, arguments) in mcp_tools(ids) {
        rows.push(rpc(
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        ));
    }
    rows
}

fn rows(ids: &Ids) -> Vec<Probe> {
    let mut rows = Vec::new();
    for route in Route::ALL {
        for (method, path, body) in probes(*route, ids) {
            let other = if method == "GET" { "POST" } else { "GET" };
            rows.push((other, path.clone(), body.clone()));
            rows.push((method, path, body));
        }
    }
    rows.push((
        "POST",
        ACCESS_DECIDE_PATH.to_owned(),
        json!({"checks": [{"action": "connector.run", "resource": {"type": "connector", "id": ids.names()[6]}}]})
            .to_string(),
    ));
    rows.push(("GET", ACCESS_DECIDE_PATH.to_owned(), String::new()));
    rows.push(("GET", "/v1/nothing".to_owned(), String::new()));
    rows
}

fn outsiders() -> &'static [Option<String>] {
    static OUTSIDERS: std::sync::OnceLock<Vec<Option<String>>> = std::sync::OnceLock::new();
    OUTSIDERS.get_or_init(|| {
        let b = seed::demo_scope().org_id;
        let forged = SigningKey::from_bytes(&[9; 32]);
        let mut tokens = vec![None];
        tokens.extend(ROLES.map(|role| Some(user(A, role))));
        tokens.extend([
            Some(signed(key(), "service", A, "owner")),
            Some(signed(&forged, "user", &b, "owner")),
            Some("Bearer nonsense".into()),
        ]);
        tokens
    })
}

fn assert_differential(
    host: &mut Host,
    vacant: &mut Host,
    ids: &Ids,
    queries: &[String],
    private: &[&str],
) -> usize {
    let mut compared = 0;
    for (method, path, body) in rows(ids) {
        for query in queries {
            for outsider in outsiders() {
                let served = send(host, method, &path, query, outsider.as_deref(), &body);
                let absent = send(vacant, method, &path, query, outsider.as_deref(), &body);
                assert_eq!(served, absent, "{method} {path}?{query}");
                assert_eq!(served.calls, 0);
                assert!(!served.engine && !served.continued && !served.scheduled);
                for id in private {
                    assert!(!served.response.body.contains(id), "{method} {path}: {id}");
                }
                compared += 1;
            }
        }
    }
    compared
}

#[test]
fn another_tenants_principal_at_b_learns_nothing() {
    let (mut b, ids) = tenant_b();
    let mut nowhere = vacant(&ids.scope);
    let at = query(&ids.scope);
    let queries = [
        at.clone(),
        query(&scope(A, "prod")),
        String::new(),
        format!("{at}&state=pending"),
        format!("{at}&limit=zz"),
    ];
    let owner = user(&ids.scope.org_id, "owner");
    let own = send(&mut b, "GET", ITEMS, &at, Some(&owner), "");
    assert_eq!(own.response.status, 200);
    let [object, decision, run, _, guard, upload, _] = ids.names();
    let private = [object, decision, run, guard, upload];
    let probes = rows(&ids);
    let outsiders = outsiders();
    crate::storage::assert_hegel(512, |case| {
        let (method, path, body) =
            &probes[case.draw(integers::<usize>().max_value(probes.len() - 1))];
        let query = &queries[case.draw(integers::<usize>().max_value(queries.len() - 1))];
        let outsider =
            outsiders[case.draw(integers::<usize>().max_value(outsiders.len() - 1))].as_deref();
        let served = send(&mut b, method, path, query, outsider, body);
        let absent = send(&mut nowhere, method, path, query, outsider, body);
        assert_eq!(served, absent, "{method} {path}?{query}");
        assert_eq!(served.calls, 0);
        assert!(!served.engine && !served.continued && !served.scheduled);
        for id in private {
            assert!(!served.response.body.contains(id), "{method} {path}: {id}");
        }
    });
    assert_eq!(
        send(&mut b, "GET", ITEMS, &at, Some(&owner), "").response,
        own.response
    );
    assert!(
        send(
            &mut b,
            "GET",
            "/v1/objects/canon.Item:profile",
            &at,
            Some(&owner),
            ""
        )
        .engine
    );
}

#[test]
fn a_member_naming_another_tenant_in_its_own_cell_learns_nothing() {
    let (_, ids) = tenant_b();
    let scope_a = scope(A, "prod");
    let mut a = seeded(&scope_a, None);
    a.get("owner", "/v1/definitions", 200);
    a.at("owner", "POST", "/v2/actions/a", &Value::Null, 404);
    let absent = ids.nowhere();
    let named_rows = rows(&ids);
    let absent_rows = rows(&absent);
    assert_eq!(named_rows.len(), absent_rows.len());
    crate::storage::assert_hegel(512, |case| {
        let role = ROLES[case.draw(integers::<usize>().max_value(ROLES.len() - 1))];
        let index = case.draw(integers::<usize>().max_value(named_rows.len() - 1));
        let (method, path, body) = &named_rows[index];
        let (_, other_path, other_body) = &absent_rows[index];
        let member = user(A, role);
        let has_named_read = (*method == "GET" || path.ends_with(":decide"))
            && (path != other_path || body != other_body)
            && Route::of(path).is_some();
        let other_scope = !has_named_read || case.draw(booleans());
        let (named_at, empty_at) = if other_scope {
            (query(&ids.scope), query(&absent.scope))
        } else {
            (query(&scope_a), query(&scope_a))
        };
        let named = send(&mut a, method, path, &named_at, Some(&member), body);
        let empty = send(
            &mut a,
            method,
            other_path,
            &empty_at,
            Some(&member),
            other_body,
        );
        assert_eq!(
            (
                named.response.status,
                ids.normalized(&named.response.body),
                named.calls
            ),
            (
                empty.response.status,
                absent.normalized(&empty.response.body),
                empty.calls
            ),
            "{role}: {method} {path}?{named_at}",
        );
        if other_scope {
            assert_eq!(named.engine, empty.engine, "{path}");
            assert!(!(200..300).contains(&named.response.status));
        } else {
            for id in [&ids.decision, &ids.run] {
                assert!(!named.response.body.contains(id.as_str()));
            }
        }
    });
}

fn provisioned(scope: &CellScope) -> Host {
    let mut cell = vacant(scope);
    let set: Vec<Value> = serde_json::from_str(include_str!(
        "../../../fixtures/demo/explorer/three-systems.definitions.json"
    ))
    .unwrap();
    let artifacts: Vec<_> = set
        .into_iter()
        .filter(|value| !norn_api::kernel_set::is_reserved(value["artifactId"].as_str().unwrap()))
        .collect();
    let body = json!({"baseSha256":norn_cell_do::base::trusted_base().unwrap().sha256(),"artifacts":artifacts});
    cell.at(
        "owner",
        "POST",
        norn_api::provision::PROVISION_PATH,
        &body,
        200,
    );
    cell
}
