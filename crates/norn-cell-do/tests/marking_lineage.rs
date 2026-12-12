//! Privacy checks on a hosted cell fed through its `ERPNext` and Shopify mappings.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "route correspondence"
)]

use crate::hosted::request as http_request;
use crate::hosted::{
    NOW, PROD_SCOPE as QUERY, bearer, document, file_tenant, json_of, prod_scope as scope, root,
};
use std::path::Path;

use norn_api::provision::PROVISION_PATH;
use norn_cell::engine::NativeEngine;
use norn_cell_do::connect::Connect;
use norn_cell_do::principal::TokenPrincipals;
use norn_cell_do::server::Response;
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

fn user(role: &str) -> String {
    bearer("user", "org_a", role, &format!("user-{role}"), false)
}

fn read<T: serde::de::DeserializeOwned>(path: &str) -> T {
    serde_json::from_str(&std::fs::read_to_string(root().join(path)).expect(path)).expect(path)
}

fn privacy_set() -> Vec<Value> {
    let mut set: Vec<Value> = read("fixtures/demo/explorer/three-systems.definitions.json");
    set.retain(|artifact| {
        let id = artifact["artifactId"].as_str().unwrap();
        id != "canon.Party.entity" && !norn_api::kernel_set::is_reserved(id)
    });
    let mut markings: Value = read("registry/privacy/artifacts/privacy.markings.entity.json");
    markings["payload"]["markings"].as_array_mut().unwrap().push(json!({
        "category":"web","id":"untrusted.web","label":"Web","severity":"high","mask":{"kind":"refuse"}
    }));
    let mut reveal: Value = read("registry/privacy/artifacts/privacy.reveal.policy.json");
    reveal["payload"]["rules"][0]["allOf"][1]["marking"]["anyOf"]
        .as_array_mut()
        .unwrap()
        .push(json!("untrusted.web"));
    set.extend([
        read("registry/privacy/overlays/canon.Party.entity.json"),
        markings,
        reveal,
        json!({
            "irVersion": "0.1", "artifactId": "canon.party.read.policy", "kind": "policy",
            "namespace": "canon", "name": "Party read", "version": "0.1.0", "lifecycle": "active",
            "scope": {}, "dependencies": [], "provenance": {"source": "system"},
            "payload": {"accessVersion": "0.1", "policyId": "canon.party.read", "rules": [{
                "ruleId": "party_read", "actions": ["norn.read"], "resourceType": "canon.Party",
                "scope": {"dimensions": ["org", "environment"]},
                "allOf": [{"role": {"anyOf": ["member", "admin", "owner"]}}]
            }]}
        }),
    ]);
    set
}

struct Cell {
    tenant: Tenant<NativeEngine>,
    tokens: TokenPrincipals,
}

impl Cell {
    fn call(&mut self, method: &str, path: &str, auth: &str, body: &str) -> Response {
        self.tenant.handle(
            &self.tokens,
            &http_request(method, path, QUERY, Some(auth), NOW, body),
        )
    }
}

fn loaded(path: &Path) -> Cell {
    let (tenant, tokens) = file_tenant(path, &scope(), Some(&[7; 32])).unwrap();
    let mut cell = Cell { tenant, tokens };
    let body = crate::hosted::submission(&privacy_set()).unwrap();
    let provisioned = cell.call("POST", PROVISION_PATH, &user("owner"), &body.to_string());
    assert_eq!(provisioned.status, 200, "{}", provisioned.body);
    let mut connect = Connect::new(&scope(), "[]", "{}").unwrap();
    let admin = user("admin");
    let host = cell.tenant.serving_host();
    for system in ["erpnext", "shopify"] {
        let export: Value = read(&format!("registry/packs/{system}/synthetic.json"));
        let body =
            json!({ "profile": export["profile"], "snapshot": export["snapshot"] }).to_string();
        let request = http_request(
            "POST",
            "/v1/observations:load",
            QUERY,
            Some(&admin),
            NOW,
            &body,
        );
        let routed = connect
            .route(host, &cell.tokens, &request, NOW * 1000)
            .expect("a connect route");
        let (status, landed) = document(&routed.response);
        assert_eq!(status, 200, "{system}: {landed}");
        assert_eq!(landed["landed"], landed["rows"], "{system}: {landed}");
    }
    cell
}

#[test]
fn record_investigation_uses_each_disclosed_route() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("mcp.sqlite"));
    check_web_fetch(&mut cell);
    let actor = user("member");
    let path = "/v1/objects/canon.Party/demo%2Fparty%2Fcustomer";
    let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{
        "name":"norn_get_object", "arguments":{"type":"canon.Party", "id":"demo/party/customer",
        "include":["links","findings","lineage"]}
    }});
    let response = cell.call("POST", "/v1/mcp", &actor, &request.to_string());
    let mut record = json_of(&response)["result"]["structuredContent"].clone();
    for section in ["links", "findings", "lineage"] {
        let direct = cell.call("GET", &format!("{path}/{section}"), &actor, "");
        assert_eq!(
            record.as_object_mut().unwrap().remove(section),
            Some(json_of(&direct))
        );
    }
    let direct = cell.call("GET", path, &actor, "");
    assert_eq!(direct.status, 200);
    assert_eq!(record, json_of(&direct));
    assert!(record["masked"]["display_name"].is_object(), "{record}");
    let outsider = bearer("user", "other_org", "owner", "outsider", false);
    let denied = cell.call("POST", "/v1/mcp", &outsider, &request.to_string());
    assert_eq!(denied.status, 403);
    assert!(!denied.body.contains("demo/party/customer"));
}

/// PRIVACY-1 on the engine: a type none of whose live rows carries a label
/// profiles on `DuckDB`, exactly as natively; a type with a marked property
/// keeps the native profile over projected values.
#[cfg(feature = "duckdb")]
#[test]
fn an_unlabeled_type_profiles_on_the_engine_and_a_marked_one_natively() {
    use norn_cell::analytics::engine::{Engine, Settings};
    use norn_cell_do::olap::InProcess;
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("a.sqlite"));
    let transport = InProcess(
        Engine::new(Settings {
            root: directory.path().join("olap"),
            memory_limit: "256MB".into(),
            threads: 1,
        })
        .unwrap(),
    );
    let without = |document: &Value| {
        let mut document = document.clone();
        let object = document.as_object_mut().unwrap();
        object.remove("engine");
        object.remove("scanLimit");
        document
    };
    let member = user("member");
    for (object_type, engine) in [("canon.Holding", "duckdb"), ("canon.Party", "cell")] {
        let path = format!("/v1/objects/{object_type}:profile");
        let (status, native) = document(&cell.call("GET", &path, &member, ""));
        assert_eq!(status, 200, "{native}");
        let request = http_request("GET", &path, QUERY, Some(&member), NOW, "");
        let host = cell.tenant.serving_host().expect("serving");
        let answered =
            norn_cell_do::server::analytics(host, &cell.tokens, &transport, None, &request)
                .expect("an engine route");
        let (status, answered) = document(&answered);
        assert_eq!(status, 200, "{answered}");
        assert_eq!(answered["engine"], engine, "{object_type}: {answered}");
        assert_eq!(without(&answered), without(&native), "{object_type}");
    }
}

/// An uncompilable reveal policy is refused atomically at apply time, keeping
/// the previous revision's grants intact; a valid revision with a transform
/// read needs read on every input type and keeps its marked column masked.
#[test]
#[rustfmt::skip]
fn an_uncompilable_reveal_policy_is_refused_and_keeps_previous_grants() {
    use norn_api::cell_definitions::APPLY_PATH;
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("a.sqlite"));
    let (admin, owner, member) = (user("admin"), user("owner"), user("member"));
    let reveal = |cell: &mut Cell, actor: &str, key: &str| {
        let body = json!({"property": "display_name", "purpose": "support case", "idempotencyKey": key});
        cell.call("POST", "/v1/objects/canon.Party/demo%2Fparty%2Fcustomer/reveal", actor, &body.to_string())
    };
    let revealed = reveal(&mut cell, &admin, "v1");
    assert_eq!(revealed.status, 200, "{}", revealed.body);
    let denied = reveal(&mut cell, &member, "member");
    assert_eq!(denied.status, 403, "{}", denied.body);
    let sql = r#"SELECT r.id AS id, r.role AS role, p.display_name AS name FROM "canon.PartyRole" r LEFT JOIN "canon.Party" p ON r.agent = p.id"#;
    let compiled = json_of(&cell.call("POST", "/v1/transforms:compile", &owner, &json!({"id": "ops.party_roles", "title": "Roles", "version": "0.1.0", "sql": sql}).to_string()));
    assert_eq!(compiled["admitted"], true, "{compiled}");
    let rule = json!({"ruleId": "owners", "actions": ["norn.read"], "resourceType": "canon.PartyRole", "allOf": [{"role": {"anyOf": ["owner"]}}], "scope": {"dimensions": ["org", "environment"]}});
    let reads = json!({"artifactId": "ops.roles.policy", "dependencies": [], "irVersion": "0.1", "kind": "policy", "lifecycle": "active", "name": "roles", "namespace": "ops",
        "payload": {"accessVersion": "0.1", "policyId": "ops.roles", "rules": [rule]}, "provenance": {"source": "authoring_sdk"}, "scope": {}, "version": "0.1.0"});
    let version = json_of(&cell.call("GET", "/v1/definitions", &admin, ""))["version"].as_u64().unwrap();
    let mut broken = privacy_set();
    let policy = broken.iter_mut().find(|artifact| artifact["artifactId"] == "privacy.reveal.policy").unwrap();
    policy["payload"]["rules"][0]["allOf"][1] = json!({ "marking": { "anyOf": [] } });
    policy["version"] = json!("0.2.0");
    broken.extend([compiled["artifact"].clone(), reads.clone()]);
    let refused = cell.call("POST", APPLY_PATH, &owner, &json!({ "artifacts": broken, "expectedVersion": version }).to_string());
    assert_eq!((refused.status, json_of(&refused)["code"].as_str()), (422, Some("defs.refused")), "{}", refused.body);
    assert_eq!(reveal(&mut cell, &admin, "v2").status, 200);
    let mut valid = privacy_set();
    valid.extend([compiled["artifact"].clone(), reads]);
    let applied = cell.call("POST", APPLY_PATH, &owner, &json!({ "artifacts": valid, "expectedVersion": version }).to_string());
    assert_eq!(applied.status, 200, "{}", applied.body);
    for (auth, leaf, status) in [(&owner, "rows", 200), (&owner, "plan", 200), (&member, "rows", 403), (&member, "plan", 403), (&bearer("user", "other_org", "owner", "outsider", false), "rows", 403)] {
        let read = cell.call("GET", &format!("/v1/transforms/ops.party_roles/{leaf}"), auth, "");
        assert_eq!(read.status, status, "{leaf}: {}", read.body);
        let rows = if leaf == "rows" && status == 200 { json_of(&read)["rows"].as_array().map_or(0, Vec::len) } else { 1 };
        assert!(rows > 0 && !["Owner", "Custodian", "Customer"].iter().any(|n| read.body.contains(&format!("\"{n}\""))), "{}", read.body);
    }
}

#[rustfmt::skip]
fn check_web_fetch(cell: &mut Cell) {
    use norn_api::web_fetch::{TOOL_NAME, WebFetchDomains, receipt, tool_result};
    use norn_cell_do::mcp::{MCP_PATH, WebFetchExchange};
    let domains = WebFetchDomains::parse(r#"{"org_a/prod":["docs.example.org"]}"#).unwrap();
    let empty = WebFetchDomains::default();
    let mut send = |role: &str, domains: &WebFetchDomains, method: &str, params: Value| {
        let body = json!({"jsonrpc":"2.0","id":9,"method":method,"params":params}).to_string();
        let mut exchange = WebFetchExchange { domains, pending: None };
        let auth = user(role);
        let req = http_request("POST", MCP_PATH, QUERY, Some(&auth), NOW, &body);
        let response = cell.tenant.handle_with_web_fetch(&cell.tokens, &req, Some(&mut exchange));
        if let Some(call) = exchange.pending {
            assert_eq!(response.status, 202);
            let url = call.policy.admit(call.url.as_deref().unwrap()).unwrap();
            let page = receipt(&call.policy, &url, (200, "text/plain"), b"local page", NOW);
            return tool_result(&call.id, Some(&page));
        }
        assert_eq!(response.status, 200, "{}", response.body);
        json_of(&response)
    };
    let list = "tools/list";
    let first = send("admin", &domains, list, json!({"limit":1}));
    assert_eq!(first["result"]["tools"].as_array().unwrap().len(), 1);
    let cursor = &first["result"]["nextCursor"];
    assert!(cursor.is_string());
    let stale = send("admin", &empty, list, json!({"cursor":cursor}));
    assert_eq!(stale["error"]["code"], -32602);
    for (role, config, offered) in [("admin", &domains, true), ("admin", &empty, false), ("member", &domains, false)] {
        let mut page = send(role, config, list, json!({"limit":7}));
        let digest = page["result"]["catalogDigest"].clone();
        assert_eq!(digest == first["result"]["catalogDigest"], offered);
        let mut count = 0;
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let result = &page["result"];
            assert_eq!(result["catalogDigest"], digest);
            let tools = result["tools"].as_array().unwrap();
            assert!(!tools.is_empty() && tools.len() <= 7);
            assert!(tools.iter().all(|tool| seen.insert(tool["name"].as_str().unwrap().to_owned())));
            count += tools.iter().filter(|t| t["name"] == TOOL_NAME).count();
            let Some(cursor) = result.get("nextCursor") else { break };
            page = send(role, config, list, json!({"limit":7,"cursor":cursor}));
        }
        assert_eq!(count, usize::from(offered));
        let call = send(role, config, "tools/call", json!({"name":TOOL_NAME,"arguments":{"url":"https://docs.example.org/page"}}));
        assert_eq!(call["id"], 9);
        if offered {
            assert_eq!(call["result"]["isError"], false);
            assert_eq!(call["result"]["structuredContent"]["marking"], "untrusted.web");
            assert_eq!(call["result"]["structuredContent"]["label"]["integrity"], "untrusted");
            assert_eq!(call["result"]["structuredContent"]["sha256"], norn_api::uploads::sha256_hex(b"local page"));
        } else { assert_eq!(call["error"]["code"], -32602); }
    }
}
